//! The `share.*` ops. `share.settings` stores the `share` section of this machine's daemon.json. The hosting ops (`share.create` and
//! the ones after it) run on the machine that owns the conversation. Only `share.create` and `share.invite` wait on the network, and they do so
//! with no lock held; the others queue frames and return. `share.join`, `share.joined` and `share.leave` are the guest's: they run on the
//! machine that joins, and only `share.leave` waits (for the host to close), with no lock held.

use ::share::mailbox::Mood;
use ::share::wire::{EndReason, GuestId, HostMsg, PROTOCOL_VERSION, Status};
use ::share::{Code, EndpointConfig, Mailbox, MailboxChannel, Nameplate, RelayUrl, ShareEndpoint, Task, WsChannel, WsMailbox};
use ktrlr_ops::agent::conversation::AgentView;
use ktrlr_ops::agent::share::{
    ProposalState, ShareAllow, ShareApprove, ShareCreate, ShareCreateIn, ShareDecider, ShareDeciderKind, ShareDeny, ShareExtend, ShareGuestIn, ShareGuestState, ShareInvite, ShareJoin, ShareJoined,
    ShareLeave, ShareList, ShareListOut, ShareProposalRef, SharePropose, ShareRef, ShareReject, ShareRemove, ShareSettings, ShareSettingsOut, ShareShow, ShareState, ShareStop, ShareView,
    ShareWithdraw,
};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Map, json};
use std::sync::Arc;

use super::{CODE_TTL_MS, EXTEND_MS, Engine, Hosted, MAX_PENDING, ShareEndReason, changed, gateway, guest, publish_all, working};
use crate::config::{self, ShareConfig};
use crate::conversation::ConvKey;
use crate::{Caller, Inner, Router, State, lock};

fn out(share: &ShareConfig) -> ShareSettingsOut {
    ShareSettingsOut { machine: LOCAL.to_owned(), enabled: share.enabled, relay: share.relay.clone(), code_server: share.code_server.clone(), name: share.name.clone() }
}

/// The section to write: what is set now, with the given fields replaced. A field that is still the default and not given
/// stays out of the file, so a later change of the default reaches it.
fn section(now: &ShareConfig, next: &ShareConfig, given: [bool; 4]) -> serde_json::Value {
    let default = ShareConfig::default();
    let mut section = Map::new();
    if given[0] || now.enabled != default.enabled {
        section.insert("enabled".into(), json!(next.enabled));
    }
    if given[1] || now.relay != default.relay {
        section.insert("relay".into(), json!(next.relay));
    }
    if given[2] || now.code_server != default.code_server {
        section.insert("code_server".into(), json!(next.code_server));
    }
    if given[3] || now.name != default.name {
        section.insert("name".into(), json!(next.name));
    }
    section.into()
}

pub fn share_handlers(router: &mut Router) {
    router.bind_free::<ShareSettings>(|inner, _, input| {
        let now = lock(&inner.config).share.clone();
        let given = [input.enabled.is_some(), input.relay.is_some(), input.code_server.is_some(), input.name.is_some()];
        if !given.contains(&true) {
            return Ok(out(&now));
        }
        let next = ShareConfig {
            enabled: input.enabled.unwrap_or(now.enabled),
            relay: input.relay.map_or(now.relay.clone(), |r| r.trim().to_owned()),
            code_server: input.code_server.map_or(now.code_server.clone(), |c| c.trim().to_owned()),
            name: input.name.map_or(now.name.clone(), |n| n.trim().to_owned()),
        };
        let config = config::write_key(&inner.options.paths.config_home, "share", &section(&now, &next, given), |c| {
            *lock(&inner.config) = c.clone();
        })
        .map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
        super::config_changed(inner);
        Ok(out(&config.share))
    });

    router.bind_free::<ShareCreate>(|inner, _, input| create(inner, input));
    router.bind::<ShareList>(|ctx, _| Ok(ShareListOut { shares: ctx.state.shares.views(), joined: ctx.state.shares.joined_views(), machines: Vec::new() }));
    router.bind_free::<ShareJoin>(|inner, _, input| guest::join(inner, input));
    router.bind_free::<ShareJoined>(|inner, _, input| guest::joined_with_rows(inner, &input.joined));
    router.bind_free::<ShareLeave>(|inner, _, input| guest::leave(inner, input));
    router.bind::<ShareShow>(|ctx, input| show(ctx.state, &input));
    router.bind::<ShareAllow>(|ctx, input| allow(ctx.state, &input));
    router.bind::<ShareDeny>(|ctx, input| deny(ctx.state, &input));
    router.bind_free::<ShareInvite>(|inner, _, input| invite(inner, &input));
    router.bind::<ShareRemove>(|ctx, input| remove(ctx.state, &input));
    router.bind::<ShareExtend>(|ctx, input| extend(ctx.state, &input));
    router.bind::<ShareStop>(|ctx, input| stop(ctx.state, &input));
    router.bind_free::<ShareApprove>(|inner, caller, input| approve(inner, caller, &input));
    router.bind_free::<ShareReject>(|inner, caller, input| reject(inner, caller, &input));
    router.bind_free::<SharePropose>(|inner, _, input| guest::propose(inner, input));
    router.bind_free::<ShareWithdraw>(|inner, _, input| guest::withdraw(inner, input));
}

/// A share's id as this daemon keeps it: a hub forwards `local/<id>`.
pub(super) fn own_id(id: &str) -> &str {
    id.strip_prefix(&format!("{LOCAL}/")).unwrap_or(id)
}

fn not_found(id: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no share {id}")).hint("ktrl share list shows them; a daemon restart ends every share and forgets it")
}

fn unavailable(message: String) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, message)
}

/// Where the endpoint binds and which relay it uses. A test that must not leave this machine asks for loopback and no relay.
pub(super) fn endpoint_config(inner: &Inner, share: &ShareConfig) -> Result<EndpointConfig, RpcError> {
    if inner.options.share_loopback {
        return Ok(EndpointConfig::new(None).loopback());
    }
    let relay: RelayUrl = share.relay.parse().map_err(|e| RpcError::new(ErrorKind::Invalid, format!("share.relay {:?} is not a URL: {e}", share.relay)))?;
    Ok(EndpointConfig::new(Some(relay)))
}

/// A code asked of the code server, with the endpoint it pairs through.
struct Allocated {
    endpoint: Arc<ShareEndpoint>,
    allowlist: Arc<gateway::Allowlist>,
    nameplate: Nameplate,
    channel: WsChannel,
}

/// Binds the endpoint if needed and asks the code server for a code. Waits on the network, so the state lock is never held.
fn allocate(engine: &Engine, config: &EndpointConfig, code_server: &str) -> Result<Allocated, RpcError> {
    engine.runtime.block_on(async {
        let (endpoint, allowlist) = engine.endpoint(config).await.map_err(|e| unavailable(format!("cannot open the sharing endpoint: {e}")))?;
        let (nameplate, channel) = WsMailbox::new(code_server.to_owned()).allocate().await.map_err(|e| unavailable(e.to_string()).hint("check share.code_server: ktrl share settings"))?;
        Ok::<_, RpcError>(Allocated { endpoint, allowlist, nameplate, channel })
    })
}

/// A code that was asked for and is not used: the code server frees it at once.
fn free_code(engine: &Engine, channel: WsChannel) {
    engine.runtime.spawn(async move {
        let _ = channel.close(Mood::Lonely).await;
    });
}

/// Starts the task that waits for a guest to type `code`.
fn start_pairing(state: &State, engine: &Engine, allocated: Allocated, code: Code, share: &str) -> Result<Task, RpcError> {
    let reports = state.shares.reports.clone().ok_or_else(|| unavailable("the daemon is stopping".into()))?;
    let guard = engine.guard_for_task().ok_or_else(|| unavailable("sharing is closing".into()))?;
    Ok(engine.runtime.spawn(gateway::pair_host(allocated.endpoint, allocated.allowlist, allocated.channel, code, share.to_owned(), reports, guard)))
}

fn sharing_off_meanwhile() -> RpcError {
    RpcError::new(ErrorKind::Invalid, "sharing was turned off while the share was being made").hint("run 'ktrl share settings --enabled true' to turn it on")
}

fn create(inner: &Arc<Inner>, input: ShareCreateIn) -> Result<ShareView, RpcError> {
    let settings = lock(&inner.config).share.clone();
    if !settings.enabled {
        return Err(RpcError::new(ErrorKind::Invalid, "sharing is turned off on this machine").hint("run 'ktrl share settings --enabled true' to turn it on"));
    }
    let conversation = crate::conversation::show(inner, &input.session, input.agent.as_deref())?;
    let Some(agent) = conversation.agent_name.clone().filter(|_| conversation.view == AgentView::Conversation && !conversation.agent.is_empty()) else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("session {} has no agent conversation to share", conversation.session))
            .hint("the agent must run in the conversation view: ktrl conversation switch <session> conversation"));
    };
    let config = endpoint_config(inner, &settings)?;
    let key = ConvKey::new(&conversation.session, &agent);
    let (engine, _creating, turned_off) = {
        let mut state = inner.state();
        if let Some(existing) = state.shares.view_for(&key) {
            return Ok(existing);
        }
        refuse_too_many_pending(&state)?;
        let turned_off = state.shares.turned_off;
        let (engine, creating) = state.shares.engine_for_create()?;
        (engine, creating, turned_off)
    };

    let allocated = allocate(&engine, &config, &settings.code_server)?;

    let code = Code::generate(allocated.nameplate);
    let mut state = inner.state();
    // The code server took its time, and the world moved: another create may have made this conversation's share, sharing may have been
    // turned off, the conversation may be gone, or other creates may have filled the room. A create that makes nothing frees its code at once.
    if let Some(existing) = state.shares.view_for(&key) {
        free_code(&engine, allocated.channel);
        return Ok(existing);
    }
    let refusal = if state.shares.turned_off != turned_off || !lock(&inner.config).share.enabled {
        Some(sharing_off_meanwhile())
    } else if crate::conversation::items_and_status(&state, &key).is_none() {
        Some(conflict("the conversation closed while the share was being made"))
    } else {
        refuse_too_many_pending_among(&state, 1).err()
    };
    if let Some(refusal) = refusal {
        free_code(&engine, allocated.channel);
        return Err(refusal);
    }
    let now = state.shares.now();
    let id = ktrlr_kernel::random_id("sh-");
    let pairing = start_pairing(&state, &engine, allocated, code, &id)?;
    let held = crate::agent_rows::row(&state, &conversation.session, &agent).ok().and_then(|row| row.conversation);
    state.shares.hosted.insert(
        id.clone(),
        Hosted {
            id: id.clone(),
            session: conversation.session.clone(),
            conversation: held,
            agent,
            program: conversation.agent.clone(),
            created_at: now,
            ends_at: input.ends.duration_ms().map(|ms| now + ms),
            history: input.history,
            code: Some(code),
            code_off: None,
            unpaired_until: Some(now + CODE_TTL_MS),
            pairing: Some(pairing),
            peers: Vec::new(),
            guests: Vec::new(),
            next_guest: 0,
            working: working(conversation.status),
            ended: None,
            proposals: Vec::new(),
            next_proposal: 0,
            used_ids: std::collections::HashMap::new(),
        },
    );
    publish_all(&mut state, [id.clone()]);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

/// `share.invite`: a new code for a share that has none out. The code is made the way `share.create` makes one, and the checks that
/// decide whether the share can take another guest run again after the wait on the code server, since the share may have changed.
fn invite(inner: &Arc<Inner>, input: &ShareRef) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let settings = lock(&inner.config).share.clone();
    let config = endpoint_config(inner, &settings)?;
    let (engine, _creating, turned_off) = {
        let mut state = inner.state();
        let hosted = state.shares.hosted.get(&id).ok_or_else(|| not_found(&id))?;
        if let Some(why) = hosted.refuse_invite(&id) {
            return Err(conflict(why).hint("ktrl share show says where each guest stands"));
        }
        let waiting_already = usize::from(hosted.state() == ShareState::Pending);
        refuse_too_many_pending_among(&state, waiting_already)?;
        let turned_off = state.shares.turned_off;
        let (engine, creating) = state.shares.engine_for_create()?;
        (engine, creating, turned_off)
    };

    let allocated = allocate(&engine, &config, &settings.code_server)?;

    let code = Code::generate(allocated.nameplate);
    let mut state = inner.state();
    let now = state.shares.now();
    let refusal = match state.shares.hosted.get(&id) {
        _ if state.shares.turned_off != turned_off => Some(sharing_off_meanwhile()),
        None => Some(not_found(&id)),
        Some(hosted) => hosted.refuse_invite(&id).map(conflict).or_else(|| {
            let waiting_already = usize::from(hosted.state() == ShareState::Pending);
            refuse_too_many_pending_among(&state, 1 + waiting_already).err()
        }),
    };
    if let Some(refusal) = refusal {
        free_code(&engine, allocated.channel);
        return Err(refusal);
    }
    let pairing = start_pairing(&state, &engine, allocated, code, &id)?;
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    hosted.code = Some(code);
    hosted.code_off = None;
    hosted.unpaired_until = Some(now + CODE_TTL_MS);
    hosted.pairing = Some(pairing);
    publish_all(&mut state, [id.clone()]);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

/// Shares that wait for a guest each hold a code on the code server: the machine keeps a few.
fn refuse_too_many_pending(state: &State) -> Result<(), RpcError> {
    refuse_too_many_pending_among(state, 0)
}

/// `own` is how many of the creates in flight are the caller's own, so it does not count itself.
fn refuse_too_many_pending_among(state: &State, own: usize) -> Result<(), RpcError> {
    if state.shares.pending().saturating_sub(own) >= MAX_PENDING {
        return Err(conflict(format!("{MAX_PENDING} shares already wait for a guest")).hint("stop one with 'ktrl share stop <share>' or let a code expire, then try again"));
    }
    Ok(())
}

fn show(state: &State, input: &ShareRef) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share);
    state.shares.view(id).ok_or_else(|| not_found(id))
}

fn conflict(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Conflict, message)
}

/// Lets a requesting guest in: it gets the welcome and the conversation as it stands, and every row after.
fn allow(state: &mut State, input: &ShareGuestIn) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let host = state.user.clone();
    let hosted = state.shares.hosted.get(&id).ok_or_else(|| not_found(&id))?;
    if hosted.ended.is_some() {
        return Err(conflict(format!("share {id} has ended")));
    }
    let key = ConvKey::new(&hosted.session, &hosted.agent);
    let (items, status) = crate::conversation::items_and_status(state, &key).ok_or_else(|| conflict("the conversation is gone"))?;

    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    let (program, ends_at, history) = (hosted.program.clone(), hosted.ends_at, hosted.history);
    let guest = hosted
        .guests
        .iter_mut()
        .find(|g| g.id == input.guest)
        .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("share {id} has no guest {}", input.guest)).hint("ktrl share show lists the guests"))?;
    let Some(out) = guest.out.as_ref().filter(|_| guest.state == ShareGuestState::Requesting) else {
        return Err(conflict(format!("guest {} of share {id} is not asking to join", input.guest)).hint("ktrl share show says where each guest stands"));
    };
    if !history {
        guest.shown_after = Some(u64::try_from(crate::now_ms()).unwrap_or(0));
    }
    let rows = items.iter().filter(|item| guest.shows(item)).map(gateway::row_of).collect();
    out.push(HostMsg::Welcome { version: PROTOCOL_VERSION, host, agent: program, ends_at, you: GuestId(guest.id), share: id.clone() });
    out.push_snapshot(rows, Status { working: working(status) });
    guest.state = ShareGuestState::Allowed;
    guest.proposals_from = if history { 0 } else { hosted.next_proposal };
    hosted.working = working(status);
    hosted.tell_all_to(input.guest);
    changed(state, vec![id.clone()]);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

/// Turns a requesting guest away: it hears so, its link closes and its endpoint id is forgotten.
fn deny(state: &mut State, input: &ShareGuestIn) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let engine = state.shares.engine.clone();
    let now = state.shares.now();
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    if hosted.ended.is_some() {
        return Err(conflict(format!("share {id} has ended")));
    }
    let guest = hosted
        .guests
        .iter_mut()
        .find(|g| g.id == input.guest)
        .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("share {id} has no guest {}", input.guest)).hint("ktrl share show lists the guests"))?;
    let Some(out) = guest.out.as_mut().filter(|_| guest.state == ShareGuestState::Requesting) else {
        return Err(conflict(format!("guest {} of share {id} is not asking to join", input.guest)).hint("ktrl share show says where each guest stands"));
    };
    out.finish(Some(HostMsg::Denied));
    guest.out = None;
    guest.state = ShareGuestState::Denied;
    if std::mem::take(&mut guest.held)
        && let Some(engine) = engine
    {
        engine.forget(guest.endpoint);
    }
    hosted.settle_waiting(now, |p| p.guest == input.guest, ProposalState::Dropped, true);
    changed(state, vec![id.clone()]);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

/// `share.remove`: takes a guest that is requesting, allowed or lost out of the share. The guest hears it was removed, its link closes once
/// that frame went out, and its endpoint is forgotten, so a redial is refused at the handshake. A lost guest has no link to tell.
fn remove(state: &mut State, input: &ShareGuestIn) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let engine = state.shares.engine.clone();
    let now = state.shares.now();
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    if hosted.ended.is_some() {
        return Err(conflict(format!("share {id} has ended")));
    }
    let guest = hosted
        .guests
        .iter_mut()
        .find(|g| g.id == input.guest)
        .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("share {id} has no guest {}", input.guest)).hint("ktrl share show lists the guests"))?;
    if !matches!(guest.state, ShareGuestState::Requesting | ShareGuestState::Allowed | ShareGuestState::Lost) {
        return Err(conflict(format!("guest {} of share {id} is not in the share", input.guest)).hint("ktrl share show says where each guest stands"));
    }
    if let Some(out) = guest.out.as_mut() {
        out.finish(Some(HostMsg::Ended { reason: EndReason::Removed, at: now }));
    }
    guest.out = None;
    guest.lost = None;
    guest.state = ShareGuestState::Removed;
    if std::mem::take(&mut guest.held)
        && let Some(engine) = engine
    {
        engine.forget(guest.endpoint);
    }
    hosted.settle_waiting(now, |p| p.guest == input.guest, ProposalState::Dropped, true);
    changed(state, vec![id.clone()]);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

/// `share.extend`: the end moves to an hour after the later of the old end and now, and the guests that are in hear it.
fn extend(state: &mut State, input: &ShareRef) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let now = state.shares.now();
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    if hosted.ended.is_some() {
        return Err(conflict(format!("share {id} has ended")));
    }
    let Some(ends_at) = hosted.ends_at else {
        return Err(conflict(format!("share {id} has no end to move: it lasts until it is stopped")).hint("ktrl share stop ends it"));
    };
    let ends_at = ends_at.max(now).saturating_add(EXTEND_MS);
    hosted.ends_at = Some(ends_at);
    for guest in hosted.guests.iter().filter(|g| g.state == ShareGuestState::Allowed) {
        if let Some(out) = &guest.out {
            out.push(HostMsg::Ends { ends_at });
        }
    }
    changed(state, vec![id.clone()]);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

/// Who a call from `caller` is, as `memory.approve` records an approver: the person at a terminal or the app by name, an agent session by its
/// label, and a session another machine relayed as an agent too.
///
/// `on_behalf_of` is for the app, which forwards an agent's call: a caller that is no verified session may name the agent it acts for and is
/// then recorded as that agent. It only ever turns a person into an agent: a verified session is recorded as itself, whatever it names.
fn decider(state: &State, caller: Option<&Caller>, on_behalf_of: Option<&ShareDecider>) -> ShareDecider {
    let author = crate::memories::caller_author(state, caller);
    let relayed = caller.is_some_and(|caller| caller.foreign_machine.is_some());
    if author.kind == ::memories::AuthorKind::Human && !relayed {
        if let Some(agent) = on_behalf_of.filter(|by| by.kind == ShareDeciderKind::Agent && !by.name.trim().is_empty()) {
            return ShareDecider { kind: ShareDeciderKind::Agent, name: agent.name.trim().to_owned() };
        }
        ShareDecider { kind: ShareDeciderKind::Person, name: if author.user.is_empty() { crate::memories::label(&author) } else { author.user } }
    } else {
        ShareDecider { kind: ShareDeciderKind::Agent, name: crate::memories::label(&author) }
    }
}

/// `share.approve`: the one path from a guest's words to the host's agent.
///
/// First the checks that can fail before anything is queued or written: the proposal still waits, its guest is still in, and the
/// conversation can take a message. A failure there leaves the proposal waiting. Then, under the state lock, the checks run again and the
/// proposal turns approved, so nothing that runs after it (a second approve, a withdraw, a leave, the end of the share) finds it waiting.
/// Only then is the text sent, off the lock, as a plain message (`conversation::send_approved`). From that moment the proposal stays
/// approved whatever happens: an error may come after the agent got the message, and sending it again would put it there twice.
fn approve(inner: &Arc<Inner>, caller: Option<&Caller>, input: &ShareProposalRef) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let (session, agent) = {
        let state = inner.state();
        let hosted = state.shares.hosted.get(&id).ok_or_else(|| not_found(&id))?;
        hosted.approvable(&id, &input.proposal, input.digest.as_deref())?;
        (hosted.session.clone(), hosted.agent.clone())
    };
    crate::conversation::can_take_message(inner, &session, &agent)?;
    let text = {
        let mut state = inner.state();
        let by = decider(&state, caller, input.on_behalf_of.as_ref());
        let now = state.shares.now();
        let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
        hosted.decide_checked(&id, &input.proposal, input.digest.as_deref(), now, ProposalState::Approved, by)?
    };
    let sent = crate::conversation::send_approved(inner, &session, &agent, &text);
    let mut state = inner.state();
    let finished = match state.shares.hosted.get_mut(&id) {
        Some(hosted) => hosted.finish_approval(&input.proposal, sent),
        None => sent.map(|_| ()),
    };
    changed(&mut state, vec![id.clone()]);
    finished?;
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

/// `share.reject`: the proposal turns rejected and the guests hear it. Nothing is sent.
fn reject(inner: &Arc<Inner>, caller: Option<&Caller>, input: &ShareProposalRef) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let mut state = inner.state();
    let by = decider(&state, caller, input.on_behalf_of.as_ref());
    let now = state.shares.now();
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    hosted.decide_checked(&id, &input.proposal, input.digest.as_deref(), now, ProposalState::Rejected, by)?;
    changed(&mut state, vec![id.clone()]);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

fn stop(state: &mut State, input: &ShareRef) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    if state.shares.view(&id).is_none() {
        return Err(not_found(&id));
    }
    let ids = state.shares.end(&id, ShareEndReason::Stopped);
    changed(state, ids);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}
