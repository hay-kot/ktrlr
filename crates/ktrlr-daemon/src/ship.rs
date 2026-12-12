//! Ship settings per session (`session.ship`): daemon.json's `ship`, then the matching rules', then the session's own,
//! which this machine keeps in its kv store. The pull request thread resolves them for each session it reads, and a
//! config edit or a `session.ship` call resolves them again at once.

use std::path::Path;
use std::sync::Arc;

use ktrlr_ops::agent::ship::{SessionShip, SessionShipIn, SessionShipOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::RpcError;
use serde_json::Value;
use sessions::Session;
use sessions::ship::{ShipLayer, ShipSettings, ShipState};

use crate::agent_sessions::{publish, resolve as resolve_session};
use crate::config::Config;
use crate::{Inner, Router, State, lock};

/// The kv namespace of each session's own settings, keyed by bare session id.
pub(crate) const OWN_NS: &str = "session.ship";

/// The session's own settings. A record that no longer parses (written by a newer daemon) counts as none.
pub(crate) fn own_layer(state: &State, session: &str) -> ShipLayer {
    match state.kv.get(OWN_NS, session) {
        Ok(entry) if entry.value.is_null() => ShipLayer::default(),
        Ok(entry) => serde_json::from_value(entry.value).unwrap_or_else(|e| {
            tracing::warn!(session, error = %e, "a session's ship settings do not parse; using the machine's");
            ShipLayer::default()
        }),
        Err(e) => {
            tracing::error!(session, error = %e.message, "cannot read a session's ship settings");
            ShipLayer::default()
        }
    }
}

/// The remote the rules match a session by: its own, else `origin` of its folder. Runs git for a folder session, so call it
/// with the state lock released.
pub(crate) fn remote_of(session: &Session) -> String {
    if !session.remote.trim().is_empty() {
        return session.remote.clone();
    }
    sessions::git::origin(&sessions::git::SYSTEM, Path::new(&session.path)).unwrap_or_default()
}

/// The canonical repository and the settings for a session of `remote` with `own` settings.
pub(crate) fn settings(config: &Config, remote: &str, own: &ShipLayer) -> (String, ShipSettings) {
    let rules = crate::rules::resolve(&config.rules, &config.agents, LOCAL, remote);
    (rules.repo, ShipSettings::default().with(&config.ship).with(&rules.ship).with(own))
}

/// Resolves the session's settings into the live state, keeping its draft and fix rounds, and remembers its remote for the
/// next config edit.
pub(crate) fn refresh(state: &mut State, config: &Config, session: &str, remote: &str) -> ShipSettings {
    let own = own_layer(state, session);
    let (_, resolved) = settings(config, remote, &own);
    state.live.ship_remotes.insert(session.to_owned(), remote.to_owned());
    let entry = state.live.ship.entry(session.to_owned()).or_insert(ShipState { settings: resolved, draft_pr: None, fix_rounds: 0 });
    entry.settings = resolved;
    resolved
}

/// A config edit: every session resolved before is resolved again and published when its settings moved.
pub(crate) fn config_changed(inner: &Arc<Inner>) {
    let config = lock(&inner.config).clone();
    let mut state = inner.state();
    let known: Vec<(String, String)> = state.live.ship_remotes.iter().map(|(id, remote)| (id.clone(), remote.clone())).collect();
    for (id, remote) in known {
        refresh(&mut state, &config, &id, &remote);
        if let Ok(session) = state.sessions.get(&id) {
            publish(&mut state, &session, "session.updated");
        }
    }
}

/// Forgets what the live state holds about sessions not in `keep`.
pub(crate) fn retain(state: &mut State, keep: impl Fn(&str) -> bool) {
    state.live.ship.retain(|id, _| keep(id));
    state.live.ship_remotes.retain(|id, _| keep(id));
}

fn session_ship(inner: &Arc<Inner>, input: &SessionShipIn) -> Result<SessionShipOut, RpcError> {
    let layer = input.layer()?;
    let session = resolve_session(&inner.state(), &input.session)?;
    let remote = remote_of(&session);
    let config = lock(&inner.config).clone();
    let mut state = inner.state();
    let before = if input.reset { ShipLayer::default() } else { own_layer(&state, &session.id) };
    let own = before.merged(&layer);
    if input.reset || !layer.is_empty() {
        let value = (!own.is_empty()).then(|| serde_json::to_value(&own).unwrap_or(Value::Null));
        state.kv.put(OWN_NS, &session.id, value.as_ref(), None)?;
    }
    let (repo, _) = settings(&config, &remote, &own);
    let ship = refresh(&mut state, &config, &session.id, &remote);
    publish(&mut state, &session, "session.updated");
    Ok(SessionShipOut { machine: LOCAL.to_owned(), session: session.id, repo, ship, own })
}

pub fn ship_handlers(router: &mut Router) {
    router.bind_free::<SessionShip>(|inner, _, input| session_ship(inner, &input));
}
