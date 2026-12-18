//! The `share.*` ops. `share.settings` stores the `share` section of this machine's daemon.json. The hosting ops (`share.create` and
//! the ones after it) run on the machine that owns the conversation. Only `share.create` waits on the network, and it does so
//! with no lock held; the others queue frames and return.

use ::share::wire::{GuestId, HostMsg, PROTOCOL_VERSION, Status};
use ::share::{Code, EndpointConfig, Mailbox, RelayUrl, WsMailbox};
use ktrlr_ops::agent::conversation::AgentView;
use ktrlr_ops::agent::share::{
    ShareAllow, ShareCreate, ShareCreateIn, ShareDeny, ShareGuestIn, ShareGuestState, ShareList, ShareListOut, ShareRef, ShareSettings, ShareSettingsOut, ShareShow, ShareStop, ShareView,
};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Map, json};
use std::sync::Arc;

use super::{CODE_TTL_MS, Hosted, ShareEndReason, changed, gateway, publish_all, working};
use crate::config::{self, ShareConfig};
use crate::conversation::ConvKey;
use crate::{Inner, Router, State, lock};

fn out(share: &ShareConfig) -> ShareSettingsOut {
    ShareSettingsOut { machine: LOCAL.to_owned(), enabled: share.enabled, relay: share.relay.clone(), code_server: share.code_server.clone() }
}

/// The section to write: what is set now, with the given fields replaced. A field that is still the default and not given
/// stays out of the file, so a later change of the default reaches it.
fn section(now: &ShareConfig, next: &ShareConfig, given: [bool; 3]) -> serde_json::Value {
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
    section.into()
}

pub fn share_handlers(router: &mut Router) {
    router.bind_free::<ShareSettings>(|inner, _, input| {
        let now = lock(&inner.config).share.clone();
        let given = [input.enabled.is_some(), input.relay.is_some(), input.code_server.is_some()];
        if !given.contains(&true) {
            return Ok(out(&now));
        }
        let next = ShareConfig {
            enabled: input.enabled.unwrap_or(now.enabled),
            relay: input.relay.map_or(now.relay.clone(), |r| r.trim().to_owned()),
            code_server: input.code_server.map_or(now.code_server.clone(), |c| c.trim().to_owned()),
        };
        let config = config::write_key(&inner.options.paths.config_home, "share", &section(&now, &next, given), |c| {
            *lock(&inner.config) = c.clone();
        })
        .map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
        super::config_changed(inner);
        Ok(out(&config.share))
    });

    router.bind_free::<ShareCreate>(|inner, _, input| create(inner, input));
    router.bind::<ShareList>(|ctx, _| Ok(ShareListOut { shares: ctx.state.shares.views(), machines: Vec::new() }));
    router.bind::<ShareShow>(|ctx, input| show(ctx.state, &input));
    router.bind::<ShareAllow>(|ctx, input| allow(ctx.state, &input));
    router.bind::<ShareDeny>(|ctx, input| deny(ctx.state, &input));
    router.bind::<ShareStop>(|ctx, input| stop(ctx.state, &input));
}

/// A share's id as this daemon keeps it: a hub forwards `local/<id>`.
fn own_id(id: &str) -> &str {
    id.strip_prefix(&format!("{LOCAL}/")).unwrap_or(id)
}

fn not_found(id: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no share {id}")).hint("ktrl share list shows them; a daemon restart ends every share and forgets it")
}

fn unavailable(message: String) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, message)
}

/// Where the endpoint binds and which relay it uses. A test that must not leave this machine asks for loopback and no relay.
fn endpoint_config(inner: &Inner, share: &ShareConfig) -> Result<EndpointConfig, RpcError> {
    if inner.options.share_loopback {
        return Ok(EndpointConfig::new(None).loopback());
    }
    let relay: RelayUrl = share.relay.parse().map_err(|e| RpcError::new(ErrorKind::Invalid, format!("share.relay {:?} is not a URL: {e}", share.relay)))?;
    Ok(EndpointConfig::new(Some(relay)))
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
    let (engine, _creating) = inner.state().shares.engine_for_create()?;

    let (endpoint, nameplate, channel) = engine.runtime.block_on(async {
        let endpoint = engine.endpoint(&config).await.map_err(|e| unavailable(format!("cannot open the sharing endpoint: {e}")))?;
        let (nameplate, channel) = WsMailbox::new(settings.code_server.clone()).allocate().await.map_err(|e| unavailable(e.to_string()).hint("check share.code_server: ktrl share settings"))?;
        Ok::<_, RpcError>((endpoint, nameplate, channel))
    })?;

    let code = Code::generate(nameplate);
    let mut state = inner.state();
    let now = state.shares.now();
    let id = ktrlr_kernel::random_id("sh-");
    let reports = state.shares.reports.clone().ok_or_else(|| unavailable("the daemon is stopping".into()))?;
    let pairing = engine.runtime.spawn(gateway::pair_host(endpoint, channel, code, id.clone(), reports));
    state.shares.hosted.insert(
        id.clone(),
        Hosted {
            id: id.clone(),
            session: conversation.session.clone(),
            agent,
            program: conversation.agent.clone(),
            created_at: now,
            ends_at: input.ends.duration_ms().map(|ms| now + ms),
            history: input.history,
            code: Some(code),
            unpaired_until: Some(now + CODE_TTL_MS),
            pairing: Some(pairing),
            peers: Vec::new(),
            guests: Vec::new(),
            next_guest: 0,
            working: working(conversation.status),
            ended: None,
        },
    );
    publish_all(&mut state, [id.clone()]);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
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
        guest.hidden = items.iter().map(|item| item.id.clone()).collect();
    }
    let rows = items.iter().filter(|item| !guest.hidden.contains(&item.id)).map(gateway::row_of).collect();
    out.push(HostMsg::Welcome { version: PROTOCOL_VERSION, host, agent: program, ends_at, you: GuestId(guest.id) });
    out.push(HostMsg::Snapshot { rows, status: Status { working: working(status) } });
    guest.state = ShareGuestState::Allowed;
    hosted.working = working(status);
    changed(state, vec![id.clone()]);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

/// Turns a requesting guest away: it hears so, its link closes and its endpoint id is forgotten.
fn deny(state: &mut State, input: &ShareGuestIn) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let engine = state.shares.engine.clone();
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
    if let Some(engine) = engine {
        engine.forget(guest.endpoint);
    }
    changed(state, vec![id.clone()]);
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
