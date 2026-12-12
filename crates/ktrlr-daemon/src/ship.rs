//! Ship settings per session (`session.ship`): daemon.json's `ship`, then the matching rules', then the session's own,
//! which this machine keeps in its kv store. The pull request thread resolves them for each session it reads, and a
//! config edit or a `session.ship` call resolves them again at once.

use std::path::Path;
use std::sync::Arc;

use ktrlr_ops::agent::ship::{PrDraftIn, PrDraftOut, PrDraftSet, PrOpen, PrOpenIn, PrOpenOut, SessionShip, SessionShipIn, SessionShipOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};
use sessions::Session;
use sessions::pr::PullRequest;
use sessions::ship::{PrDraft, ShipLayer, ShipSettings, ShipState};

use crate::agent_sessions::{forge_of, publish, resolve as resolve_session};
use crate::config::Config;
use crate::forge::{Forge, github_branch};
use crate::github::{ApiCall, api};
use crate::{Inner, Router, State, lock};

/// A pull request GitHub answers with is a few KiB.
const MAX_ANSWER: usize = 1 << 20;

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

/// The session's live ship entry, resolved first when the poll has not reached the session yet.
fn entry<'a>(state: &'a mut State, config: &Config, session: &Session, remote: &str) -> &'a mut ShipState {
    if !state.live.ship.contains_key(&session.id) {
        refresh(state, config, &session.id, remote);
    }
    state.live.ship.get_mut(&session.id).expect("refresh inserts the session")
}

fn pr_draft(inner: &Arc<Inner>, input: PrDraftIn) -> Result<PrDraftOut, RpcError> {
    let session = resolve_session(&inner.state(), &input.session)?;
    crate::reviews::checkout(&session)?;
    let remote = remote_of(&session);
    let config = lock(&inner.config).clone();
    let draft = PrDraft { title: input.title.trim().to_owned(), body: input.body.trim().to_owned() };
    let mut state = inner.state();
    entry(&mut state, &config, &session, &remote).draft_pr = Some(draft.clone());
    publish(&mut state, &session, "session.updated");
    Ok(PrDraftOut { machine: LOCAL.to_owned(), session: session.id, draft, opened: None })
}

fn unsupported(what: &str) -> RpcError {
    RpcError::new(ErrorKind::Unsupported, format!("opening a pull request needs GitHub; {what} is not supported yet"))
}

/// Opens the pull request of the session's branch on GitHub. Nothing is sent before every check passed, so a refusal changed nothing.
pub(crate) fn pr_open(inner: &Arc<Inner>, input: &PrOpenIn) -> Result<PrOpenOut, RpcError> {
    let session = resolve_session(&inner.state(), &input.session)?;
    let dir = crate::reviews::checkout(&session)?.to_path_buf();
    let forges = lock(&inner.config).forges.clone();
    let (forge, host, remote_url) = forge_of(&session, &forges).ok_or_else(|| unsupported("the forge of the checkout's remote"))?;
    if forge != Forge::GitHub {
        return Err(unsupported(&format!("{forge:?} ({host})")));
    }
    let branch = sessions::git::branch(&dir).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("session {} is on a detached HEAD", session.name)).hint("check out a branch first"))?;
    let (_, branch_ref) = github_branch(&host, &remote_url, &branch).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("the remote {remote_url:?} names no owner and repository")))?;
    let status = sessions::git::status(&dir).ok_or_else(|| RpcError::new(ErrorKind::Unavailable, "git could not read the checkout"))?;
    let base = input.base.clone().or_else(|| status.base.clone()).unwrap_or_else(|| "main".to_owned());
    if branch == base {
        return Err(RpcError::new(ErrorKind::Invalid, format!("the checkout is on {base}, the branch a pull request would merge into")).hint("create a branch for the work first"));
    }
    if status.ahead.is_none() || status.unpushed.unwrap_or(0) > 0 || status.ahead.unwrap_or(0) > 0 {
        return Err(RpcError::new(ErrorKind::Conflict, format!("branch {branch} has commits that are not on origin")).hint("push the branch first"));
    }
    let remote = remote_of(&session);
    let config = lock(&inner.config).clone();
    let (settings, saved) = {
        let mut state = inner.state();
        if let Some(open) = state.live.pr.get(&session.id).filter(|pr| pr.state == "open") {
            return Err(RpcError::new(ErrorKind::Conflict, format!("branch {branch} has pull request #{} open", open.number)).detail(json!({ "url": open.url })));
        }
        let entry = entry(&mut state, &config, &session, &remote);
        (entry.settings, entry.draft_pr.clone())
    };
    let (title, body) = match (&input.title, saved) {
        (Some(title), saved) => (title.trim().to_owned(), input.body.clone().or(saved.map(|d| d.body)).unwrap_or_default()),
        (None, Some(saved)) => (saved.title, input.body.clone().unwrap_or(saved.body)),
        (None, None) => return Err(RpcError::new(ErrorKind::Invalid, "the pull request needs a title").hint("give title, or ask the session's agent to draft one with ktrl pr draft")),
    };
    let draft = input.draft.unwrap_or(settings.draft);
    let repo = format!("{}/{}", branch_ref.owner, branch_ref.name);
    let request = json!({ "title": title, "body": body, "head": branch, "base": base, "draft": draft });
    let endpoint = format!("repos/{repo}/pulls");
    let answer = api(&inner.options.gh_program, &host, &ApiCall { method: "POST", endpoint: &endpoint, accept: None, body: Some(&request), max_answer: MAX_ANSWER })
        .map_err(|e| RpcError::new(ErrorKind::Unavailable, e).hint(format!("gh auth login --hostname {host}")))?;
    let opened: Value = serde_json::from_str(&answer).map_err(|e| RpcError::new(ErrorKind::Internal, format!("GitHub's answer is not a pull request: {e}")))?;
    let number = opened["number"].as_u64().ok_or_else(|| RpcError::new(ErrorKind::Internal, "GitHub's answer names no pull request number"))?;
    let url = opened["html_url"].as_str().unwrap_or_default().to_owned();
    let mut state = inner.state();
    let pr = PullRequest { number, url: url.clone(), state: "open".to_owned(), draft, checks: None, title, additions: 0, deletions: 0 };
    state.live.pr.insert(session.id.clone(), pr);
    if let Some(entry) = state.live.ship.get_mut(&session.id) {
        entry.draft_pr = None;
        entry.fix_rounds = 0;
    }
    publish(&mut state, &session, "session.updated");
    Ok(PrOpenOut { machine: LOCAL.to_owned(), session: session.id, number, url, draft, base, branch })
}

pub fn ship_handlers(router: &mut Router) {
    router.bind_free::<SessionShip>(|inner, _, input| session_ship(inner, &input));
    router.bind_free::<PrDraftSet>(|inner, _, input| pr_draft(inner, input));
    router.bind_free::<PrOpen>(|inner, _, input| pr_open(inner, &input));
}
