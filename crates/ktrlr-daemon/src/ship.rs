//! Ship settings per session (`session.ship`): daemon.json's `ship`, then the matching rules', then the session's own,
//! which this machine keeps in its kv store. The pull request thread resolves them for each session it reads, and a
//! config edit or a `session.ship` call resolves them again at once.

use std::path::Path;
use std::sync::Arc;

use ktrlr_ops::agent::ship::{PrDraftIn, PrDraftOut, PrDraftSet, PrOpen, PrOpenIn, PrOpenOut, SessionShip, SessionShipIn, SessionShipOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::terminals::SendText;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};
use sessions::Session;
use sessions::pr::PullRequest;
use sessions::ship::{OpenMode, OpenStep, PrChange, PrDraft, Reaction, ShipLayer, ShipSettings, ShipState, open_step, pr_changes, reaction, ready};
use sessions::view::Role;
use sessions::{NewNotification, NotificationKind, NotificationLevel, NotificationTarget};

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
    let entry = state.live.ship.entry(session.to_owned()).or_insert(ShipState { settings: resolved, draft_pr: None, fix_rounds: 0, offered: false });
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

/// A reaction the pull request poll found due for a session.
pub(crate) struct Due {
    session: Session,
    pr: PullRequest,
    change: PrChange,
    reaction: Reaction,
    max_fix_rounds: u32,
}

/// What moved on the session's pull request since the last read and what its settings do about it. Counts each message to
/// the agent as a fix round here, under the lock, so two polls never both send the last one. A new pull request number starts
/// the count again.
pub(crate) fn due(state: &mut State, session: &Session, before: Option<&PullRequest>, now: &PullRequest) -> Vec<Due> {
    let Some(ship) = state.live.ship.get_mut(&session.id) else { return Vec::new() };
    if before.is_some_and(|b| b.number != now.number) {
        ship.fix_rounds = 0;
    }
    let mut found = Vec::new();
    for change in pr_changes(before, now) {
        let Some(reaction) = reaction(&ship.settings, change, ship.fix_rounds) else { continue };
        if reaction == Reaction::Agent {
            ship.fix_rounds += 1;
        }
        found.push(Due { session: session.clone(), pr: now.clone(), change, reaction, max_fix_rounds: ship.settings.max_fix_rounds });
    }
    found
}

/// The open step due for a session whose pull request lookup found none. Marks it taken under the lock; a branch that is not
/// ready clears the mark, so the next ready stretch acts again.
pub(crate) fn open_due(state: &mut State, session: &Session, found_none: bool) -> Option<(Session, OpenStep)> {
    let is_ready = found_none && state.live.git.get(&session.id).is_some_and(ready);
    let ship = state.live.ship.get_mut(&session.id)?;
    if !is_ready {
        ship.offered = false;
        return None;
    }
    let step = open_step(ship)?;
    ship.offered = true;
    Some((session.clone(), step))
}

/// Runs the open steps off the poll's thread: opening calls GitHub and asking for a draft types into a terminal.
pub(crate) fn react_open(inner: &Arc<Inner>, steps: Vec<(Session, OpenStep)>) {
    if steps.is_empty() {
        return;
    }
    let inner = Arc::clone(inner);
    let spawned = std::thread::Builder::new().name("ktrl-ship-open".into()).spawn(move || {
        for (session, step) in steps {
            open_one(&inner, &session, step);
        }
    });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start the pull request open steps");
    }
}

fn open_one(inner: &Arc<Inner>, session: &Session, step: OpenStep) {
    let target = || NotificationTarget { session: Some(session.id.clone()), terminal: None, task: None };
    let raise = |level, title: String, body: String, url: Option<String>| {
        let new = NewNotification::raised(LOCAL, NotificationKind::Agent, level, title, Some(body), Some("ship".to_owned()), target()).opening(url);
        if let Err(e) = crate::notifications::append(&mut inner.state(), &new) {
            tracing::warn!(session = %session.id, error = %e.message, "cannot store a pull request notification");
        }
    };
    match step {
        OpenStep::Offer => raise(
            NotificationLevel::Needs,
            "Ready to open a pull request".to_owned(),
            format!("{}: the branch is pushed. Open it from the branch popup, or run ktrl pr open {}.", session.name, session.name),
            None,
        ),
        OpenStep::AskDraft => {
            if let Err(e) = send_to_agent(inner, &session.id, &draft_request(&session.id)) {
                raise(
                    NotificationLevel::Needs,
                    "Ready to open a pull request".to_owned(),
                    format!("{}: the branch is pushed, but ktrlr couldn't ask the agent for a draft: {}", session.name, e.message),
                    None,
                );
            }
        }
        OpenStep::Open => match pr_open(inner, &PrOpenIn { session: session.id.clone(), ..PrOpenIn::default() }) {
            Ok(out) => raise(NotificationLevel::Success, format!("Opened pull request #{}", out.number), format!("{}: {}", session.name, out.url), Some(out.url)),
            Err(e) => raise(NotificationLevel::Needs, "Couldn't open the pull request".to_owned(), format!("{}: {}", session.name, e.message), None),
        },
    }
}

/// What the agent reads when `auto` needs a draft. The words match the open-pr dialog's Ask agent to draft.
fn draft_request(session: &str) -> String {
    format!(
        "Draft the pull request for this branch and hand it to ktrlr: run `ktrl pr draft {session} --title \"<title>\" --body \"<body>\"`. Write the title like the recent commit subjects (git log) and the body for a reviewer: what changed and why. Do not open the pull request."
    )
}

/// Runs the reactions off the poll's thread: catching up runs git and telling the agent types into a terminal.
pub(crate) fn react(inner: &Arc<Inner>, due: Vec<Due>) {
    if due.is_empty() {
        return;
    }
    let inner = Arc::clone(inner);
    let spawned = std::thread::Builder::new().name("ktrl-ship-react".into()).spawn(move || {
        for d in due {
            react_one(&inner, &d);
        }
    });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start the pull request reactions");
    }
}

fn react_one(inner: &Arc<Inner>, d: &Due) {
    match d.reaction {
        Reaction::Notify => notify(inner, d, NotificationLevel::Needs, None),
        Reaction::OutOfRounds => {
            let body = format!("ktrlr stopped telling the agent after {} rounds on this pull request.", d.max_fix_rounds);
            notify(inner, d, NotificationLevel::Needs, Some(body));
        }
        Reaction::Agent => tell_agent(inner, d, &agent_message(d, None)),
        Reaction::CatchUp => match crate::diff::sync_branch(inner, &d.session.id) {
            Ok(_) => notify(inner, d, NotificationLevel::Info, Some("ktrlr caught the branch up with its base.".to_owned())),
            Err(e) => {
                if take_round(inner, &d.session.id) {
                    tell_agent(inner, d, &agent_message(d, Some(&e.message)));
                } else {
                    notify(inner, d, NotificationLevel::Needs, Some(format!("Catching up failed: {}", e.message)));
                }
            }
        },
    }
}

/// Counts a message to the agent that the poll did not count (a clash while catching up). False past `max_fix_rounds`.
fn take_round(inner: &Arc<Inner>, session: &str) -> bool {
    let mut state = inner.state();
    let Some(ship) = state.live.ship.get_mut(session) else { return false };
    if ship.fix_rounds >= ship.settings.max_fix_rounds {
        return false;
    }
    ship.fix_rounds += 1;
    true
}

fn title(d: &Due) -> String {
    let n = d.pr.number;
    match d.change {
        PrChange::ChecksFailed => format!("Checks failed on #{n}"),
        PrChange::NewReviews => format!("New review on #{n}"),
        PrChange::Conflicts => format!("#{n} conflicts with its base"),
    }
}

fn notify(inner: &Arc<Inner>, d: &Due, level: NotificationLevel, detail: Option<String>) {
    let what = format!("{}: {}", d.session.name, d.pr.title);
    let body = detail.map_or_else(|| what.clone(), |detail| format!("{what}\n{detail}"));
    let target = NotificationTarget { session: Some(d.session.id.clone()), terminal: None, task: None };
    let new = NewNotification::raised(LOCAL, NotificationKind::Agent, level, title(d), Some(body), Some("ship".to_owned()), target).opening(Some(d.pr.url.clone()));
    if let Err(e) = crate::notifications::append(&mut inner.state(), &new) {
        tracing::warn!(session = %d.session.id, error = %e.message, "cannot store a pull request notification");
    }
}

/// What the agent reads. It names the pull request and the gh command that shows the problem, and keeps the agent off GitHub's
/// conversation: replies there come from the person.
fn agent_message(d: &Due, clash: Option<&str>) -> String {
    let (n, url) = (d.pr.number, &d.pr.url);
    match (d.change, clash) {
        (PrChange::ChecksFailed, _) => format!("The checks on pull request #{n} ({url}) failed. Read why with `gh pr checks {n}` and the failing run's log, fix it, run the tests, commit and push."),
        (PrChange::NewReviews, _) => format!(
            "Pull request #{n} ({url}) has a new review. Read it with `gh pr view {n} --comments`, change what you agree with, commit and push. Do not reply on GitHub; list anything you disagree with here."
        ),
        (PrChange::Conflicts, None) => format!("Pull request #{n} ({url}) conflicts with its base. Catch the branch up with the base, settle the conflicts, run the tests and push."),
        (PrChange::Conflicts, Some(why)) => {
            format!("Pull request #{n} ({url}) conflicts with its base, and ktrlr could not catch it up: {why}. Catch the branch up with the base, settle the conflicts, run the tests and push.")
        }
    }
}

/// Types the message into the session's agent; with no agent to take it, the person gets a notification instead. Never types into
/// a shell, where the message would run as a command.
fn tell_agent(inner: &Arc<Inner>, d: &Due, text: &str) {
    if let Err(e) = send_to_agent(inner, &d.session.id, text) {
        notify(inner, d, NotificationLevel::Needs, Some(format!("Couldn't tell the agent: {}", e.message)));
    }
}

fn send_to_agent(inner: &Arc<Inner>, session: &str, text: &str) -> Result<(), RpcError> {
    let options = SendText::default();
    if crate::conversation::deliver(inner, session, None, text, &options)?.is_some() {
        return Ok(());
    }
    let (_, _, address, role) = crate::agent_sessions::target(inner, session, None)?;
    if role != Role::Agent {
        return Err(RpcError::new(ErrorKind::NotFound, "the session has no agent running"));
    }
    crate::terminals::send_text(inner.terminals.as_ref(), &address, text, &options).map(|_| ())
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
    let auto = {
        let mut state = inner.state();
        let ship = entry(&mut state, &config, &session, &remote);
        ship.draft_pr = Some(draft.clone());
        let auto = ship.settings.open == OpenMode::Auto;
        publish(&mut state, &session, "session.updated");
        auto
    };
    let (mut opened, mut held) = (None, None);
    if auto {
        match pr_open(inner, &PrOpenIn { session: session.id.clone(), ..PrOpenIn::default() }) {
            Ok(out) => opened = Some(out),
            Err(e) if e.data.hint.is_empty() => held = Some(e.message),
            Err(e) => held = Some(format!("{}: {}", e.message, e.data.hint)),
        }
    }
    Ok(PrDraftOut { machine: LOCAL.to_owned(), session: session.id, draft, opened, held })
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
    let pr = PullRequest { number, url: url.clone(), state: "open".to_owned(), draft, checks: None, title, additions: 0, deletions: 0, mergeable: None, head: String::new(), reviews: 0 };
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
