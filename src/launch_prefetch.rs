//! The window's first core reads, made on a thread as soon as the core answers, before fonts, mods and the window
//! load. The window's own first read waits for the main thread, which is busy with the first frames, so restored panes
//! appeared a beat after the window, and their terminals a beat after that. With these, the window builds its panes in
//! its constructor and draws the terminals on screen from the first frame. The others replay right after it
//! (`AppWindow::replay_kept_terminals`).

use crate::mirror_sync::{Outcome, Work};
use core_client::{Attached, Core};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// The core's event subscription (channel, events, snapshot), as `Core::subscribe` returns it.
pub type Subscription = (u32, async_channel::Receiver<core_client::Stream>, Value);

/// A restored terminal, attached at the size the core has for it.
pub struct Preattached {
    pub attached: Attached,
    pub size: (u16, u16),
}

pub struct Prefetched {
    pub subscription: Option<Subscription>,
    /// This machine's layout read, as `mirror_sync::round` gives it.
    pub layout: (String, Outcome),
    /// By terminal address.
    pub terminals: HashMap<String, Preattached>,
}

struct Pending {
    layout: mpsc::Receiver<(Arc<Core>, Option<Subscription>, (String, Outcome))>,
    terminals: mpsc::Receiver<HashMap<String, Preattached>>,
}

static PREFETCH: Mutex<Option<Pending>> = Mutex::new(None);

pub fn start(core: Arc<Core>) {
    let (layout_tx, layout) = mpsc::sync_channel(1);
    let (terminals_tx, terminals) = mpsc::sync_channel(1);
    *PREFETCH.lock().unwrap_or_else(|e| e.into_inner()) = Some(Pending { layout, terminals });
    // Settings and the theme are per thread: read them here, on the main thread.
    let facts = crate::terminal::launch_display_facts();
    let spawned = std::thread::Builder::new().name("launch-prefetch".into()).spawn(move || {
        crate::launch_log::mark("layout_prefetch", "");
        let subscription = core.subscribe().ok();
        let layout = crate::mirror_sync::round(&core, Work { machine: String::new(), version: 0, write: None });
        crate::launch_log::mark("layout_prefetched", "");
        let restore = match (&subscription, &layout.1) {
            (Some((_, _, snapshot)), Outcome::Read(document, _)) => Some((document.clone(), snapshot.clone())),
            _ => None,
        };
        if layout_tx.send((core.clone(), subscription, layout)).is_err() {
            return;
        }
        let Some((document, snapshot)) = restore else { return };
        let attached = attach_restored(&core, &document, &snapshot, &facts);
        crate::launch_log::mark("terminals_prefetched", &attached.len().to_string());
        if let Err(mpsc::SendError(unused)) = terminals_tx.send(attached) {
            detach_all(&core, unused);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot read the layout ahead of the window");
    }
}

/// The prefetched reads, if they were made on this same core. Waits up to `wait` in all: a window that opens without
/// them shows no panes until its own read lands, which is the beat they are there to remove. Terminals still being
/// attached when the wait ends are left to their views, and the prefetch detaches them.
pub fn take(core: &Arc<Core>, wait: Duration) -> Option<Prefetched> {
    let pending = PREFETCH.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    let until = std::time::Instant::now() + wait;
    let (prefetched_on, subscription, layout) = pending.layout.recv_timeout(wait).ok()?;
    if !Arc::ptr_eq(&prefetched_on, core) {
        return None;
    }
    let terminals = pending.terminals.recv_timeout(until.saturating_duration_since(std::time::Instant::now())).unwrap_or_default();
    Some(Prefetched { subscription, layout, terminals })
}

pub fn detach_all(core: &Core, terminals: HashMap<String, Preattached>) {
    for pre in terminals.into_values() {
        core.detach(pre.attached.channel);
    }
}

/// Attaches every live local terminal of the layout at the size the core has for it, which is the size its pane had
/// when the app last ran: the core repaints at that size, and the pane's first fit changes nothing. A pane that fits
/// another size resizes the live terminal, as any pane resize does. Remote terminals are left to their views: their
/// machine may still be dialing.
fn attach_restored(core: &Core, document: &crate::mirror::Document, snapshot: &Value, facts: &Value) -> HashMap<String, Preattached> {
    let mut model = crate::model::Model::default();
    document.replace(&mut model, None);
    let sizes: HashMap<&str, (u16, u16)> = live_sizes(snapshot);
    let mut attached = HashMap::new();
    for tab in model.tabs() {
        for node in tab.root.terminals() {
            let Some(address) = node.terminal().filter(|a| !a.contains('/')) else { continue };
            let Some(&size) = sizes.get(address) else { continue };
            if attached.contains_key(address) {
                continue;
            }
            match core.attach(address, size.0, size.1, facts.clone(), true) {
                Ok(a) => {
                    attached.insert(address.to_owned(), Preattached { attached: a, size });
                }
                Err(e) => tracing::debug!(%address, error = %e, "not attached ahead of the window"),
            }
        }
    }
    attached
}

fn live_sizes(snapshot: &Value) -> HashMap<&str, (u16, u16)> {
    let dim = |t: &Value, k: &str| t[k].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|n| *n > 0);
    snapshot["terminals"].as_array().into_iter().flatten().filter(|t| t["state"] == "live").filter_map(|t| Some((t["address"].as_str()?, (dim(t, "cols")?, dim(t, "rows")?)))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_live_terminals_with_a_size_are_attached_ahead() {
        let snapshot = json!({ "terminals": [
            { "address": "t1", "state": "live", "cols": 100, "rows": 30 },
            { "address": "t2", "state": "exited", "cols": 80, "rows": 24 },
            { "address": "t3", "state": "live" },
            { "address": "t4", "state": "live", "cols": 0, "rows": 24 },
        ] });
        assert_eq!(live_sizes(&snapshot), HashMap::from([("t1", (100, 30))]));
    }
}
