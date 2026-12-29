//! The share's command level (`share.level`) and the agent's skip mode. Only a person at the host changes the level. At Skip the agent runs in
//! its own mode that never asks (claude Bypass permissions, codex Full access), and `share_skips` keeps a row that owes the agent its earlier
//! mode: the agent's stored mode never becomes the skip mode while the row exists (`sessions::store::write_agent`), a launch takes the skip
//! mode only while a live share is at Skip (`launch_mode`), and the earlier mode comes back when the level leaves Skip, the share ends, the
//! host picks a mode, or the daemon starts again after a crash.

use std::collections::BTreeMap;
use std::sync::Arc;

use ::share::wire::{self, HostMsg};
use ktrlr_ops::agent::share::{ShareDecider, ShareDeciderKind, ShareGuestState, ShareRole, ShareView};
use ktrlr_ops::agent::share_commands::{CommandLevel, ShareLevelIn, SkipState};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use sessions::share_actions::{ShareActionRow, ShareSkipRow};
use sessions::{LOCAL_MACHINE, NewNotification, NotificationKind, NotificationLevel, NotificationTarget};

use super::{Hosted, Shares, changed};
use crate::conversation::ConvKey;
use crate::conversation::mode_switch::{self, Switched};
use crate::{Caller, Inner, State};

/// How long the agent has to report its earlier mode before the host reads that it did not.
pub(crate) const RESTORE_CONFIRM_MS: u64 = 30_000;

/// The notification source of an agent still in its skip mode after its share.
pub(crate) const STUCK_SOURCE: &str = "share-skip";

/// An agent that owes its earlier mode and has not reported it yet.
#[derive(Clone, Debug, Default)]
pub(super) struct Restore {
    since: u64,
    /// codex finishes its running turn in the skip mode first.
    finishing: bool,
    notified: bool,
    /// The live share's view went out again when the restore turned late. Stuck is worked out from the clock, so nothing else would send it.
    shown_late: bool,
    /// The agent's program, kept from the share that owed the restore: the share may be gone when the notification is due.
    program: String,
}

pub(super) type Restores = BTreeMap<ConvKey, Restore>;

fn wire_level(level: CommandLevel) -> wire::CommandLevel {
    match level {
        CommandLevel::OnlyMe => wire::CommandLevel::OnlyMe,
        CommandLevel::Editors => wire::CommandLevel::Editors,
        CommandLevel::Skip => wire::CommandLevel::Skip,
    }
}

fn level_word(level: CommandLevel) -> &'static str {
    match level {
        CommandLevel::OnlyMe => "only_me",
        CommandLevel::Editors => "editors",
        CommandLevel::Skip => "skip",
    }
}

fn conflict(why: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Conflict, why)
}

/// The words people read for an agent's skip mode.
fn skip_label(program: &str) -> &'static str {
    match crate::conversation::skip_mode_of(program) {
        Some("bypassPermissions") => "Bypass permissions",
        Some("full-access") => "Full access",
        _ => "its mode that never asks",
    }
}

impl Hosted {
    /// Why the agent does not ask the host before it acts now, as the host and its Editors read it. At Skip that is the level, whatever mode
    /// the agent last reported: the switch may still be on its way, and the level is what holds.
    pub(super) fn unasked(&self) -> Option<String> {
        let why = self.brake.as_ref().err()?;
        if self.at_skip() {
            return Some(format!("{} is in {} for Skip all permissions", self.program, skip_label(&self.program)));
        }
        Some(why.clone())
    }

    fn key(&self) -> ConvKey {
        ConvKey::new(&self.session, &self.agent)
    }

    /// The levels the host may pick: Skip only for an agent with a skip mode. pi has none, and still has the other two: Editors answer its
    /// extensions' dialogs.
    pub(super) fn levels(&self) -> Vec<CommandLevel> {
        let mut levels = vec![CommandLevel::OnlyMe, CommandLevel::Editors];
        if crate::conversation::skip_mode_of(&self.program).is_some() {
            levels.push(CommandLevel::Skip);
        }
        levels
    }

    /// The words for the agent's skip mode, when the share has Skip.
    pub(super) fn skip_mode_label(&self) -> Option<String> {
        self.levels().contains(&CommandLevel::Skip).then(|| skip_label(&self.program).to_owned())
    }

    pub(super) fn level(&self) -> CommandLevel {
        self.commands.level
    }

    /// The level as the guests' frames carry it.
    pub(super) fn wire_level(&self) -> Option<wire::CommandLevel> {
        Some(wire_level(self.level()))
    }

    fn at_skip(&self) -> bool {
        self.ended.is_none() && self.level() == CommandLevel::Skip
    }

    /// Tells every allowed guest the level, and each Editor what it may do now.
    fn tell_level(&self, host: &str) {
        for guest in self.guests.iter().filter(|g| g.state == ShareGuestState::Allowed) {
            let Some(out) = &guest.out else { continue };
            out.push(HostMsg::Level { level: self.wire_level() });
            if guest.role == ShareRole::Editor {
                out.push(HostMsg::Role { role: super::roles::wire_role(guest.role), can: self.can_for(guest), by: host.to_owned() });
            }
        }
    }

    /// Sets the level, tells the guests and logs who set it. Answers the level before.
    fn put_level(&mut self, state_sessions: &sessions::SessionStore, level: CommandLevel, by: &ShareDecider, host: &str, at: u64) -> CommandLevel {
        let was = self.commands.level;
        self.commands.level = level;
        if level != CommandLevel::Skip {
            self.commands.skip_state = None;
        }
        self.tell_level(host);
        let row = ShareActionRow {
            machine: LOCAL_MACHINE.to_owned(),
            share: self.id.clone(),
            session: self.session.clone(),
            agent: self.agent.clone(),
            kind: "level".into(),
            item: None,
            tool: None,
            outcome: level_word(level).to_owned(),
            guest: None,
            guest_name: None,
            guest_role: None,
            decided_kind: by.kind.word().to_owned(),
            decided_by: by.name.clone(),
            at,
        };
        if let Err(e) = state_sessions.record_share_action(&row) {
            tracing::warn!(share = %self.id, "cannot log a level change: {e}");
        }
        was
    }
}

/// Whether a live share of `key` is at Skip.
pub(crate) fn skipping(state: &State, key: &ConvKey) -> bool {
    state.shares.hosted.values().any(|h| h.is_for(key) && h.at_skip())
}

fn skip_row(state: &State, key: &ConvKey) -> Option<ShareSkipRow> {
    match state.sessions.share_skip(key.session(), key.agent()) {
        Ok(row) => row,
        Err(e) => {
            tracing::warn!(session = %key.session(), "cannot read the agent's skip row: {e}");
            None
        }
    }
}

/// The mode a launch of `key` takes in place of its stored one: the skip mode while a live share is at Skip. None: the stored mode, which
/// is the earlier one whenever a skip row exists.
pub(crate) fn launch_mode(state: &State, key: &ConvKey) -> Option<&'static str> {
    let program = state.shares.hosted.values().find(|h| h.is_for(key) && h.at_skip())?.program.clone();
    skip_row(state, key)?;
    crate::conversation::skip_mode_of(&program)
}

/// Whether a skip row of `key` exists, owed or not: the agent's own record of its mode (a transcript, a rollout) is not to be believed then.
pub(crate) fn has_row(state: &State, key: &ConvKey) -> bool {
    skip_row(state, key).is_some()
}

/// Whether the agent of `key` still owes its earlier mode: no share is at Skip, and the agent has not reported a mode that ends the row. A
/// message written now could run in the skip mode, so none goes until it has (`queue::deliver_next`).
pub(crate) fn owes_earlier_mode(state: &State, key: &ConvKey) -> bool {
    !skipping(state, key) && has_row(state, key)
}

/// The mode the running agent of `key` owes now: the skip mode while a share is at Skip, else the earlier one.
pub(crate) fn owed_live_mode(state: &State, key: &ConvKey) -> Option<String> {
    let row = skip_row(state, key)?;
    Some(if skipping(state, key) { row.skip_mode } else { row.earlier_live })
}

/// `share.level`: only a person at the host changes it, here or through a hub (`by`, which the edge wrote).
pub(super) fn set_level(inner: &Arc<Inner>, caller: Option<&Caller>, input: &ShareLevelIn) -> Result<ShareView, RpcError> {
    let id = super::ops::own_id(&input.share).to_owned();
    let (key, action) = {
        let mut state = inner.state();
        let by = input.by.clone().unwrap_or_else(|| super::caller_decider(&state, caller));
        if by.kind != ShareDeciderKind::Person {
            return Err(conflict("only a person at the host sets who answers the agent").hint("the host picks it in the share's People pane"));
        }
        let host = state.user.clone();
        let now = state.shares.now();
        let hosted = state.shares.hosted.get(&id).ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no share {id}")))?;
        if hosted.ended.is_some() {
            return Err(conflict(format!("share {id} has ended")));
        }
        if !hosted.levels().contains(&input.level) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{} has no mode that never asks", hosted.program)));
        }
        if hosted.commands.level == input.level {
            return state.shares.view(&id).ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no share {id}")));
        }
        let key = hosted.key();
        let skip = crate::conversation::skip_mode_of(&hosted.program);
        let to_skip = input.level == CommandLevel::Skip;
        let mut already_skips = false;
        if to_skip && let Some(skip) = skip {
            let row = agent_row(&state, &key);
            let earlier_live = crate::conversation::reported_mode(&state, &key).filter(|mode| mode != skip).or_else(|| row.clone()).unwrap_or_else(|| "default".to_owned());
            // The host chose the skip mode itself: there is nothing to switch, and nothing owed when the level leaves Skip.
            already_skips = earlier_live == skip;
            if !already_skips {
                let skip_row = ShareSkipRow {
                    machine: LOCAL_MACHINE.to_owned(),
                    session: key.session().to_owned(),
                    agent: key.agent().to_owned(),
                    earlier_mode: row,
                    earlier_live,
                    skip_mode: skip.to_owned(),
                    set_at: now,
                };
                state.sessions.put_share_skip(&skip_row).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
                state.shares.restores.remove(&key);
            }
        }
        let st = &mut *state;
        let (hosted, store) = (&mut st.shares.hosted, &st.sessions);
        let hosted = hosted.get_mut(&id).ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no share {id}")))?;
        let was = hosted.put_level(store, input.level, &by, &host, now);
        if to_skip {
            hosted.commands.skip_state = Some(if already_skips { SkipState::On } else { SkipState::Starting });
            hosted.commands.level_note = None;
        }
        tracing::info!(share = %id, level = level_word(input.level), by = %by.name, "a share's command level was set");
        changed(&mut state, vec![id.clone()]);
        let action = match (was == CommandLevel::Skip, to_skip) {
            (false, true) if already_skips => None,
            (false, true) => Some(true),
            (true, false) => Some(false),
            _ => None,
        };
        (key, action)
    };
    match action {
        Some(true) => {
            let switched = mode_switch::switch(inner, &key);
            self::switched(inner, &key, switched);
        }
        Some(false) => restore_owed(inner, &key),
        None => {}
    }
    inner.state().shares.view(&id).ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no share {id}")))
}

/// The stored mode of `key`'s agent row.
fn agent_row(state: &State, key: &ConvKey) -> Option<String> {
    crate::agent_rows::row(state, key.session(), key.agent()).ok().and_then(|row| row.mode)
}

/// What a switch for `key` did, for the row and the shares' state.
pub(crate) fn switched(inner: &Arc<Inner>, key: &ConvKey, switched: Switched) {
    let mut state = inner.state();
    let ids = shares_of(&state, key);
    if skipping(&state, key) {
        if switched == Switched::AtTurnEnd {
            for hosted in state.shares.hosted.values_mut().filter(|h| h.is_for(key) && h.at_skip()) {
                hosted.commands.level_note = Some(format!("{} switches to {} when its turn ends", hosted.program, skip_label(&hosted.program)));
            }
        }
    } else {
        match switched {
            Switched::NotRunning | Switched::Restarted => {
                drop_row(inner, &mut state, key);
            }
            // The turn or the replay can end, and the switch run, before this takes the lock: then nothing is owed any more.
            Switched::AtTurnEnd if has_row(&state, key) => {
                state.shares.restores.entry(key.clone()).or_default().finishing = true;
            }
            Switched::AtTurnEnd => {}
            Switched::Live => {}
        }
    }
    changed(&mut state, ids);
}

fn shares_of(state: &State, key: &ConvKey) -> Vec<String> {
    state.shares.hosted.values().filter(|h| h.is_for(key)).map(|h| h.id.clone()).collect()
}

fn drop_row(inner: &Inner, state: &mut State, key: &ConvKey) {
    let record = crate::conversation::record_len(inner, state, key);
    if let Err(e) = state.sessions.drop_share_skip(key.session(), key.agent(), record.as_ref().map(|(id, len)| (id.as_str(), *len))) {
        tracing::warn!(session = %key.session(), "cannot drop the agent's skip row: {e}");
    }
    state.shares.restores.remove(key);
}

/// A process of `key` started in the stored mode, so what the one before it owed is settled. claude reports its mode only with its first
/// message, which would wait for that report.
pub(crate) fn launched_in_own_mode(inner: &Inner, state: &mut State, key: &ConvKey) {
    if owes_earlier_mode(state, key) {
        drop_row(inner, state, key);
        changed(state, shares_of(state, key));
    }
}

/// Gives the agent of `key` back its earlier mode, unless a live share is still at Skip. The stored mode is written straight, past the checks
/// of `conversation.mode`, which refuses a terminal view, a closed row and a running codex turn.
pub(crate) fn restore_owed(inner: &Arc<Inner>, key: &ConvKey) {
    {
        let mut state = inner.state();
        if skipping(&state, key) {
            return;
        }
        match state.sessions.restore_share_skip(key.session(), key.agent()) {
            Ok(Some(_)) => {}
            Ok(None) => {
                state.shares.restores.remove(key);
                return;
            }
            Err(e) => {
                tracing::warn!(session = %key.session(), "cannot give the agent its earlier mode back: {e}");
                return;
            }
        };
        let now = state.shares.now();
        let program = state.shares.hosted.values().find(|h| h.is_for(key)).map(|h| h.program.clone()).unwrap_or_default();
        let restore = state.shares.restores.entry(key.clone()).or_insert(Restore { since: now, ..Restore::default() });
        if restore.program.is_empty() {
            restore.program = program;
        }
        crate::conversation::mode_stored(&mut state, key);
    }
    let switched = mode_switch::switch(inner, key);
    self::switched(inner, key, switched);
}

/// The agent of `key` reported `mode`: at Skip, the skip mode turns the shares' state to On; after it, any other mode settles what it owed.
pub(crate) fn mode_seen(inner: &Arc<Inner>, key: &ConvKey, mode: &str) {
    let mut state = inner.state();
    let Some(row) = skip_row(&state, key) else { return };
    let ids = shares_of(&state, key);
    if skipping(&state, key) {
        if mode == row.skip_mode {
            for hosted in state.shares.hosted.values_mut().filter(|h| h.is_for(key) && h.at_skip()) {
                hosted.commands.skip_state = Some(SkipState::On);
                hosted.commands.level_note = None;
            }
        }
    } else if mode != row.skip_mode {
        drop_row(inner, &mut state, key);
        changed(&mut state, ids);
        drop(state);
        crate::conversation::deliver_queued(inner, key);
        return;
    }
    changed(&mut state, ids);
}

/// The agent of `key` refused a mode switch: a share that waited for its skip mode goes back to Me and Editors and says why.
pub(crate) fn mode_refused(inner: &Arc<Inner>, key: &ConvKey, why: &str) {
    let mut state = inner.state();
    let host = state.user.clone();
    let now = state.shares.now();
    let by = ShareDecider { kind: ShareDeciderKind::Other, name: "the agent refused its skip mode".to_owned() };
    let st = &mut *state;
    let (hosted, store) = (&mut st.shares.hosted, &st.sessions);
    let mut ids = Vec::new();
    for share in hosted.values_mut().filter(|h| h.is_for(key) && h.at_skip() && h.commands.skip_state == Some(SkipState::Starting)) {
        share.put_level(store, CommandLevel::Editors, &by, &host, now);
        share.commands.skip_state = Some(SkipState::Refused);
        share.commands.level_note = Some(format!("{} refused {}: {why}", share.program, skip_label(&share.program)));
        ids.push(share.id.clone());
    }
    if !ids.is_empty() && !skipping(&state, key) {
        drop_row(inner, &mut state, key);
    }
    changed(&mut state, ids);
}

/// The host picked a mode for `key`'s agent: that pick ends Skip on every share of the conversation, and the row goes first so the pick is
/// what the agent's row keeps.
///
/// Runs under the same lock hold as the pick's own checks, so no turn starts in between. A pick that `switches_live` keeps the row and now
/// owes the pick: the agent may refuse it, and only its report of a mode other than the skip mode ends the row (`mode_seen`). Till then the
/// queue holds, and a late confirm starts the agent again in the stored mode (`restart_unconfirmed`). A pick of the skip mode itself owes
/// nothing: the person chose it.
pub(crate) fn host_picked_mode(inner: &Inner, state: &mut State, key: &ConvKey, picked: &str, switches_live: bool) {
    let host = state.user.clone();
    let now = state.shares.now();
    let by = ShareDecider { kind: ShareDeciderKind::Person, name: format!("{host} picked a mode") };
    let st = &mut *state;
    let (hosted, store) = (&mut st.shares.hosted, &st.sessions);
    let mut ids = Vec::new();
    for share in hosted.values_mut().filter(|h| h.is_for(key) && h.at_skip()) {
        share.put_level(store, CommandLevel::Editors, &by, &host, now);
        ids.push(share.id.clone());
    }
    match skip_row(state, key) {
        Some(row) if switches_live && row.skip_mode != picked => {
            if let Err(e) = state.sessions.owe_share_skip_mode(key.session(), key.agent(), picked) {
                tracing::warn!(session = %key.session(), "cannot note the mode the host picked: {e}");
            }
            let now = state.shares.now();
            let program = state.shares.hosted.values().find(|h| h.is_for(key)).map(|h| h.program.clone()).unwrap_or_default();
            state.shares.restores.insert(key.clone(), Restore { since: now, program, ..Restore::default() });
        }
        Some(_) => drop_row(inner, state, key),
        None => {}
    }
    changed(state, ids);
}

/// Shares do not outlive the daemon, so at start every skip row is owed: each agent's stored mode goes back to its earlier one before anything
/// launches an agent. The rows stay until the reattached agents report the earlier mode (`after_reattach`).
pub(crate) fn recover_at_start(inner: &Arc<Inner>) {
    let mut state = inner.state();
    let rows = match state.sessions.share_skips(LOCAL_MACHINE) {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!("cannot read the agents a share left in their skip mode: {e}");
            return;
        }
    };
    for row in rows {
        if let Err(e) = state.sessions.restore_share_skip(&row.session, &row.agent) {
            tracing::warn!(session = %row.session, "cannot give the agent its earlier mode back: {e}");
        }
    }
}

/// After the agents an earlier daemon left running were taken over: each one still owed its earlier mode gets it.
pub(crate) fn after_reattach(inner: &Arc<Inner>) {
    let rows = inner.state().sessions.share_skips(LOCAL_MACHINE).unwrap_or_default();
    for row in rows {
        restore_owed(inner, &ConvKey::new(&row.session, &row.agent));
    }
}

impl Shares {
    /// Fills in the level part of `view`, which needs what the shares owe beyond `hosted`.
    pub(super) fn level_view(&self, hosted: &Hosted, view: &mut ShareView) {
        if hosted.at_skip() {
            return;
        }
        let Some(restore) = self.restores.get(&hosted.key()) else { return };
        let label = skip_label(&hosted.program);
        if restore.finishing {
            view.skip_state = Some(SkipState::Finishing);
            view.level_note = Some(format!("{} finishes this turn in {label}", hosted.program));
        } else if self.now().saturating_sub(restore.since) >= RESTORE_CONFIRM_MS {
            view.skip_state = Some(SkipState::Stuck);
            view.level_note = Some(format!("{} is still in {label}", hosted.program));
        }
    }
}

/// An agent whose share is over and that did not report its earlier mode in time gets one notification that says so. The daemon stops it only to start it again in its earlier mode, between turns and while
/// prompts wait (`restart_unconfirmed`).
/// Returns the live shares whose view now shows Stuck, for the caller to send again, and every agent whose restore is late: a prompt queued
/// after it turned late still needs the agent started again.
pub(super) fn tell_stuck(state: &mut State) -> (Vec<String>, Vec<ConvKey>) {
    let now = state.shares.now();
    let mut late_live = Vec::new();
    for (key, restore) in state.shares.restores.iter_mut() {
        if restore.shown_late || restore.finishing || now.saturating_sub(restore.since) < RESTORE_CONFIRM_MS {
            continue;
        }
        restore.shown_late = true;
        late_live.extend(state.shares.hosted.iter().filter(|(_, h)| h.is_for(key) && h.ended.is_none()).map(|(id, _)| id.clone()));
    }
    let stuck: Vec<(ConvKey, String)> = state
        .shares
        .restores
        .iter()
        .filter(|(key, restore)| !restore.notified && now.saturating_sub(restore.since) >= RESTORE_CONFIRM_MS && !state.shares.hosted.values().any(|h| h.is_for(key) && h.ended.is_none()))
        .map(|(key, restore)| (key.clone(), restore.program.clone()))
        .collect();
    for (key, program) in stuck {
        if super::answers::run_of(state, &key).is_none() {
            state.shares.restores.remove(&key);
            continue;
        }
        if let Some(restore) = state.shares.restores.get_mut(&key) {
            restore.notified = true;
        }
        let title = format!("{} is still in {}", if program.is_empty() { "The agent" } else { &program }, skip_label(&program));
        let body = "A share switched it to its mode that never asks, and it has not gone back since the share ended. Stop the agent if you do not want that.";
        let target = NotificationTarget { session: Some(key.session().to_owned()), agent: Some(key.agent().to_owned()), ..NotificationTarget::default() };
        let new = NewNotification::raised(LOCAL_MACHINE, NotificationKind::Agent, NotificationLevel::Needs, title, Some(body.to_owned()), Some(STUCK_SOURCE.to_owned()), target);
        match crate::notifications::append(state, &new) {
            Ok(row) => state.hub.publish(Topic::Sessions, "ship.notify", crate::ship::notify_data(&row)),
            Err(e) => tracing::warn!(session = %key.session(), error = %e.message, "cannot store the notification of an agent still in its skip mode"),
        }
    }
    let late = state.shares.restores.iter().filter(|(_, restore)| restore.shown_late && !restore.finishing).map(|(key, _)| key.clone()).collect();
    (late_live, late)
}
