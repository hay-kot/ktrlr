//! The `share.*` ops. `share.settings` stores the `share` section of this machine's daemon.json. The hosting ops (`share.create` and
//! the ones after it) run on the machine that owns the conversation. Only `share.create` and `share.invite` wait on the network, and they do so
//! with no lock held; the others queue frames and return. `share.join`, `share.joined` and `share.leave` are the guest's: they run on the
//! machine that joins, and only `share.leave` waits (for the host to close), with no lock held.

use ::share::mailbox::Mood;
use ::share::wire::{EndReason, GuestId, HostMsg, PROTOCOL_VERSION, Status};
use ::share::{Code, EndpointConfig, Invite, Mailbox, MailboxChannel, Nameplate, RelayUrl, RoomHost, ShareEndpoint, Task, WsChannel, WsListener, WsMailbox};
use ktrlr_ops::agent::conversation::AgentView;
use ktrlr_ops::agent::share::{
    ProposalState, ShareAllow, ShareApprove, ShareChat, ShareChatIn, ShareCreate, ShareCreateIn, ShareDecider, ShareDeciderKind, ShareDecision, ShareDecisionKind, ShareDecisions, ShareDecisionsIn,
    ShareDecisionsOut, ShareDeny, ShareExtend, ShareGuestIn, ShareGuestState, ShareInvite, ShareInviteIn, ShareJoin, ShareJoined, ShareJoinedChat, ShareJoinedImage, ShareJoinedStop,
    ShareJoinedTyping, ShareLeave, ShareLink, ShareLinkIn, ShareLinkOut, ShareList, ShareListOut, ShareProposalRef, SharePropose, ShareRef, ShareReject, ShareRemove, ShareRole, ShareRoleIn,
    ShareSetRole, ShareSettings, ShareSettingsIn, ShareSettingsOut, ShareShow, ShareState, ShareStop, ShareTyping, ShareTypingIn, ShareTypingOut, ShareUninvite, ShareView, ShareWithdraw,
};
use ktrlr_ops::agent::share_commands::{ShareAnswer, ShareLevel};
use ktrlr_ops::agent::share_diff::{ShareJoinedDiff, ShareJoinedDiffFiles};
use ktrlr_ops::agent::share_documents::{ShareDiffShow, ShareJoinedDocument, ShareJoinedDocuments, ShareParts};
use ktrlr_ops::agent::share_tasks::ShareJoinedTasks;
use ktrlr_ops::agent::share_threads::{ShareComment, ShareDeleteComment, ShareEditComment, ShareJoinedThread, ShareJoinedThreads, ShareReply, ShareResolve, ShareSendThreads, ShareThreads};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Map, json};
use std::sync::Arc;

use super::invites::InviteLink;
use super::roles::RoleWork;
use super::thread_requests::HostAct;
use super::{
    CODE_TTL_MS, EXTEND_MS, Engine, Hosted, MAX_PENDING, ShareEndReason, changed, chat, documents, gateway, guest, joined_diff, joined_documents, joined_tasks, joined_threads, parts, publish_all,
    roles, thread_ops, working,
};
use crate::config::{self, ShareConfig};
use crate::conversation::ConvKey;
use crate::{Caller, Inner, Router, State, lock};

fn out(share: &ShareConfig) -> ShareSettingsOut {
    ShareSettingsOut { machine: LOCAL.to_owned(), enabled: share.enabled, relay: share.relay.clone(), code_server: share.code_server.clone(), name: share.name.clone(), relay_only: share.relay_only }
}

/// The fields the call sets, trimmed. Only these go to the file: a field left alone keeps what the file has, also when another call
/// writes it at the same time, and a field that is still the default stays out so a later change of the default reaches it.
fn given_fields(input: &ShareSettingsIn) -> Map<String, serde_json::Value> {
    let mut fields = Map::new();
    if let Some(enabled) = input.enabled {
        fields.insert("enabled".into(), json!(enabled));
    }
    for (key, value) in [("relay", &input.relay), ("code_server", &input.code_server), ("name", &input.name)] {
        if let Some(value) = value {
            fields.insert(key.into(), json!(value.trim()));
        }
    }
    if let Some(relay_only) = input.relay_only {
        fields.insert("relay_only".into(), json!(relay_only));
    }
    fields
}

pub fn share_handlers(router: &mut Router) {
    router.bind_free::<ShareSettings>(|inner, _, input| {
        let fields = given_fields(&input);
        if fields.is_empty() {
            return Ok(out(&lock(&inner.config).share));
        }
        let config = config::merge_fields(&inner.options.paths.config_home, "share", fields, |c| {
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
    router.bind::<ShareJoinedImage>(|ctx, input| guest::joined_image(ctx.state, &input));
    router.bind::<ShareJoinedTasks>(|ctx, input| joined_tasks::read(ctx.state, &input));
    router.bind_free::<ShareLeave>(|inner, _, input| guest::leave(inner, input));
    router.bind::<ShareShow>(|ctx, input| show(ctx.state, &input));
    router.bind::<ShareDecisions>(|ctx, input| decisions(ctx.state, &input));
    router.bind::<ShareAllow>(|ctx, input| allow(ctx.state, &input));
    router.bind::<ShareDeny>(|ctx, input| deny(ctx.state, &input));
    router.bind_free::<ShareInvite>(|inner, _, input| invite(inner, &input));
    router.bind::<ShareRemove>(|ctx, input| remove(ctx.state, &input));
    router.bind::<ShareUninvite>(|ctx, input| uninvite(ctx.state, &input));
    router.bind::<ShareLink>(|ctx, input| link_text(ctx.state, &input));
    router.bind_free::<ShareSetRole>(|inner, caller, input| set_role(inner, caller, &input));
    router.bind::<ShareParts>(|ctx, input| parts::set_parts(ctx.state, ctx.caller, &input));
    router.bind::<ShareDiffShow>(|ctx, input| parts::show_held(ctx.state, ctx.caller, &input));
    router.bind::<ShareJoinedDocuments>(|ctx, input| joined_documents::list(ctx.state, &input.joined));
    router.bind::<ShareJoinedDiff>(|ctx, input| joined_diff::list(ctx.state, &input.joined));
    router.bind_free::<ShareJoinedDiffFiles>(|inner, _, input| joined_diff::read(inner, &input));
    router.bind_free::<ShareJoinedThreads>(|inner, _, input| joined_threads::read(inner, &input));
    router.bind_free::<ShareJoinedThread>(|inner, _, input| joined_threads::act(inner, &input));
    router.bind_free::<ShareJoinedDocument>(|inner, _, input| joined_documents::read(inner, &input));
    router.bind::<ShareTyping>(|ctx, input| typing(ctx.state, &input));
    router.bind::<ShareChat>(|ctx, input| chat(ctx.state, input));
    router.bind::<ShareThreads>(|ctx, input| thread_ops::threads(ctx.state, &input));
    router.bind_free::<ShareComment>(|inner, caller, input| thread_ops::comment(inner, caller, &input));
    router.bind::<ShareReply>(|ctx, input| thread_ops::act(ctx.state, ctx.caller, input.on_behalf_of.as_ref(), &input.thread, HostAct::Reply(input.text)));
    router.bind::<ShareResolve>(|ctx, input| thread_ops::act(ctx.state, ctx.caller, input.on_behalf_of.as_ref(), &input.thread, HostAct::Resolve(!input.reopen)));
    router.bind::<ShareEditComment>(|ctx, input| thread_ops::act(ctx.state, ctx.caller, input.on_behalf_of.as_ref(), &input.thread, HostAct::Edit(input.comment, input.text)));
    router.bind::<ShareDeleteComment>(|ctx, input| thread_ops::act(ctx.state, ctx.caller, input.on_behalf_of.as_ref(), &input.thread, HostAct::Delete(input.comment)));
    router.bind_free::<ShareSendThreads>(|inner, _, input| thread_ops::send(inner, &input));
    router.bind::<ShareExtend>(|ctx, input| extend(ctx.state, &input));
    router.bind::<ShareStop>(|ctx, input| stop(ctx.state, &input));
    router.bind_free::<ShareApprove>(|inner, caller, input| approve(inner, caller, &input));
    router.bind_free::<ShareReject>(|inner, caller, input| reject(inner, caller, &input));
    router.bind_free::<SharePropose>(|inner, _, input| guest::propose(inner, input));
    router.bind_free::<ShareJoinedChat>(|inner, _, input| guest::joined_chat(inner, input));
    router.bind_free::<ShareJoinedTyping>(|inner, _, input| guest::joined_typing(inner, &input));
    router.bind_free::<ShareJoinedStop>(|inner, _, input| guest::joined_stop(inner, &input));
    router.bind_free::<ShareWithdraw>(|inner, _, input| guest::withdraw(inner, input));
    router.bind_free::<ShareLevel>(|inner, caller, input| super::skip::set_level(inner, caller, &input));
    router.bind_free::<ShareAnswer>(|inner, _, input| super::answers::joined_answer(inner, &input));
}

/// A share's id as this daemon keeps it: a hub forwards `local/<id>`.
pub(super) fn own_id(id: &str) -> &str {
    id.strip_prefix(&format!("{LOCAL}/")).unwrap_or(id)
}

pub(super) fn not_found(id: &str) -> RpcError {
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
    let config = EndpointConfig::new(Some(relay));
    #[cfg(feature = "test-utils")]
    let config = if inner.options.share_insecure_relay_tls { config.insecure_relay_tls() } else { config };
    Ok(if share.relay_only { config.relay_only() } else { config })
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

/// What a create offers its first guests: a one-time code, or the room of an invite link.
enum Offer {
    Code { allocated: Allocated, code: Code },
    Link(Room),
}

impl Offer {
    /// An offer that made nothing: a code is freed on the code server at once, and a room goes when its listener drops.
    fn discard(self, engine: &Engine) {
        if let Offer::Code { allocated, .. } = self {
            free_code(engine, allocated.channel);
        }
    }
}

/// The room of an invite link, held by this host on the code server.
struct Room {
    endpoint: Arc<ShareEndpoint>,
    allowlist: Arc<gateway::Allowlist>,
    mailbox: WsMailbox,
    listener: WsListener,
    invite: Invite,
    ttl: std::time::Duration,
}

/// The longest the code server holds a room. The host takes the room back with its token when the listener drops, and asks for a new one after that.
const MAX_ROOM_TTL: std::time::Duration = std::time::Duration::from_secs(4 * 60 * 60);

/// Binds the endpoint if needed and listens on a fresh room. A code server that does not know rooms answers here, so the op fails and no
/// share is made. Waits on the network, so the state lock is never held.
fn open_room(engine: &Engine, config: &EndpointConfig, code_server: &str, link: &ShareLinkIn) -> Result<Room, RpcError> {
    engine.runtime.block_on(async {
        let (endpoint, allowlist) = engine.endpoint(config).await.map_err(|e| unavailable(format!("cannot open the sharing endpoint: {e}")))?;
        let invite = Invite::generate(endpoint.id());
        let ttl = link.expires.duration_ms().map_or(MAX_ROOM_TTL, |ms| std::time::Duration::from_millis(ms).min(MAX_ROOM_TTL));
        let mailbox = WsMailbox::new(code_server.to_owned());
        let listener = mailbox.listen(&invite.room(), None, ttl).await.map_err(|e| unavailable(e.to_string()).hint("check share.code_server: ktrl share settings"))?;
        Ok::<_, RpcError>(Room { endpoint, allowlist, mailbox, listener, invite, ttl })
    })
}

/// Starts the task that answers the knocks on `room`.
fn start_invite_host(state: &State, engine: &Engine, room: Room, role: ShareRole, link: &ShareLinkIn, share: &str, now: u64) -> Result<InviteLink, RpcError> {
    let reports = state.shares.reports.clone().ok_or_else(|| unavailable("the daemon is stopping".into()))?;
    let guard = engine.guard_for_task().ok_or_else(|| unavailable("sharing is closing".into()))?;
    let Room { endpoint, allowlist, mailbox, listener, invite, ttl } = room;
    let host = gateway::InviteHost { endpoint, allowed: allowlist, mailbox, invite: invite.clone(), share: share.to_owned(), reports, guard, sleep: gateway::real_sleep() };
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let task = engine.runtime.spawn(gateway::invite_host(host, listener, ttl, stopped));
    Ok(InviteLink::new(invite, role, link.uses, link.expires.duration_ms().map(|ms| now + ms), task, stop))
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
    let held_by = |state: &State| crate::agent_rows::row(state, &conversation.session, &agent).ok().and_then(|row| row.conversation);
    // Asked with the id the slot holds now, `still_holds` refuses only an agent that may be leaving it.
    let refuse_unsettled = |state: &State| {
        crate::conversation::still_holds(state, &conversation.session, &agent, held_by(state).as_deref()).map_err(|_| {
            conflict("the agent is leaving its conversation for a new one, or ktrlr is still reading it back")
                .hint("try again when it is done with what it was sent; if that does not help, send it a message, or stop the session and start it again")
        })
    };
    let (engine, _creating, turned_off, asked_for) = {
        let mut state = inner.state();
        if let Some(answer) = existing_share(&state, &key, input.role, input.link.is_some()) {
            return answer;
        }
        refuse_unsettled(&state)?;
        refuse_too_many_pending(&state)?;
        let turned_off = state.shares.turned_off;
        let (engine, creating) = state.shares.engine_for_create()?;
        (engine, creating, turned_off, held_by(&state))
    };

    let offer = match &input.link {
        None => {
            let allocated = allocate(&engine, &config, &settings.code_server)?;
            let code = Code::generate(allocated.nameplate);
            Offer::Code { allocated, code }
        }
        Some(link) => Offer::Link(open_room(&engine, &config, &settings.code_server, link)?),
    };
    let mut state = inner.state();
    let held = held_by(&state);
    // The code server took its time, and the world moved: another create may have made this conversation's share, sharing may have been
    // turned off, the conversation may be gone, or other creates may have filled the room. A create that makes nothing frees its code at once.
    if let Some(answer) = existing_share(&state, &key, input.role, input.link.is_some()) {
        offer.discard(&engine);
        return answer;
    }
    let refusal = if state.shares.turned_off != turned_off || !lock(&inner.config).share.enabled {
        Some(sharing_off_meanwhile())
    } else if crate::conversation::items_and_status(&state, &key).is_none() {
        Some(conflict("the conversation closed while the share was being made"))
    // An agent that picks its own id may report its first one during the wait. That is not a move.
    } else if asked_for.is_some() && asked_for != held {
        Some(conflict("the agent moved to another conversation while the share was being made").hint("share it again to share the new conversation"))
    } else {
        refuse_unsettled(&state).and_then(|()| refuse_too_many_pending_among(&state, 1)).err()
    };
    if let Some(refusal) = refusal {
        offer.discard(&engine);
        return Err(refusal);
    }
    let now = state.shares.now();
    let id = ktrlr_kernel::random_id("sh-");
    let (code, unpaired_until, pairing, invite) = match offer {
        Offer::Code { allocated, code } => (Some(code), Some(now + CODE_TTL_MS), Some(start_pairing(&state, &engine, allocated, code, &id)?), None),
        Offer::Link(room) => {
            let link = input.link.as_ref().expect("a link offer comes from a link input");
            (None, None, None, Some(start_invite_host(&state, &engine, room, input.role.unwrap_or_default(), link, &id, now)?))
        }
    };
    let brake = crate::conversation::brake_why(&state, &key);
    let session_name = state.sessions.get(&conversation.session).ok().and_then(|session| ::share::wire::clean_session(&session.name)).unwrap_or_default();
    let project = state.sessions.get(&conversation.session).ok().and_then(|session| documents::project_of(&session));
    let documents = project.map(|project| Arc::new(documents::SharedDocuments::new(project, input.documents == Some(true))));
    let tasks = Arc::new(super::tasks::SharedTasks::default());
    tasks.switch(input.tasks == Some(true));
    let diff = Arc::new(super::diff::SharedDiff::new(id.clone(), conversation.session.clone(), input.diff == Some(true), state.shares.diff_nudge()));
    state.shares.hosted.insert(
        id.clone(),
        Hosted {
            id: id.clone(),
            session: conversation.session.clone(),
            session_name,
            conversation: held,
            agent,
            program: conversation.agent.clone(),
            created_at: now,
            ends_at: input.ends.duration_ms().map(|ms| now + ms),
            history: input.history,
            code,
            code_role: input.role.unwrap_or_default(),
            code_off: None,
            invite,
            unpaired_until,
            pairing,
            peers: Vec::new(),
            guests: Vec::new(),
            images: Arc::default(),
            next_guest: 0,
            working: working(conversation.status),
            brake: brake.clone().map_err(|unasked| unasked.why),
            brake_settled: brake.is_err_and(|unasked| unasked.settled),
            editor_yes: None,
            tickets: std::collections::BTreeMap::new(),
            queue_moved: false,
            ended: None,
            proposals: Vec::new(),
            next_proposal: 0,
            used_ids: std::collections::HashMap::new(),
            returns: std::collections::HashMap::new(),
            host_typing: None,
            typing_seen: Vec::new(),
            typing_told: Vec::new(),
            typing_sent_at: None,
            chat: std::collections::VecDeque::new(),
            chat_rates: std::collections::HashMap::new(),
            host_lines: 0,
            tasks,
            chat_count: 0,
            documents,
            diff: Some(diff),
            commands: super::answers::Commands::default(),
            threads: Arc::default(),
            thread_rates: std::collections::HashMap::new(),
            sendings: std::collections::HashMap::new(),
            host_tickets: std::collections::BTreeMap::new(),
            threads_written: std::collections::VecDeque::new(),
            threads_moved: std::collections::BTreeSet::new(),
            cards_moved: false,
        },
    );
    state.shares.look_at_documents(documents::Look::Share(id.clone()));
    state.shares.look_at_diff(super::diff::Look::Share(id.clone()));
    super::tasks::tasks_changed(&mut state, &[]);
    publish_all(&mut state, [id.clone()]);
    let view = state.shares.view(&id).ok_or_else(|| not_found(&id));
    drop(state);
    crate::conversation::start_host_probe(inner, &key);
    view
}

/// `share.invite`: a new code for a share that has none out. The code is made the way `share.create` makes one, and the checks that
/// decide whether the share can take another guest run again after the wait on the code server, since the share may have changed.
fn invite(inner: &Arc<Inner>, input: &ShareInviteIn) -> Result<ShareView, RpcError> {
    if let Some(link) = &input.link {
        return invite_link(inner, input, link);
    }
    let id = own_id(&input.share).to_owned();
    let settings = lock(&inner.config).share.clone();
    let config = endpoint_config(inner, &settings)?;
    let (engine, _creating, turned_off) = {
        let mut state = inner.state();
        let hosted = state.shares.hosted.get(&id).ok_or_else(|| not_found(&id))?;
        if let Some(why) = hosted.refuse_invite(&id, true) {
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
        Some(hosted) => hosted.refuse_invite(&id, true).map(conflict).or_else(|| {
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
    hosted.code_role = input.role.unwrap_or_default();
    hosted.code_off = None;
    hosted.unpaired_until = Some(now + CODE_TTL_MS);
    hosted.pairing = Some(pairing);
    publish_all(&mut state, [id.clone()]);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

/// `share.invite` with a link: a new link for several guests, in place of the share's current one. The room is taken from the code server the
/// way `share.create` takes a code, with no lock held, and the checks run again after the wait.
fn invite_link(inner: &Arc<Inner>, input: &ShareInviteIn, link: &ShareLinkIn) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let settings = lock(&inner.config).share.clone();
    let config = endpoint_config(inner, &settings)?;
    let (engine, _creating, turned_off, old_room) = {
        let mut state = inner.state();
        let hosted = state.shares.hosted.get(&id).ok_or_else(|| not_found(&id))?;
        if let Some(why) = hosted.refuse_invite(&id, false) {
            return Err(conflict(why).hint("ktrl share show says where each guest stands"));
        }
        let turned_off = state.shares.turned_off;
        let (engine, creating) = state.shares.engine_for_create()?;
        let now = state.shares.now();
        // The old room goes back to the code server before the new one is asked for: a key holds three rooms, and a dropped room stays two minutes.
        // Its guests that did not get in yet go with it: a host that replaces a leaked link must not see the stranger's card.
        let had_link = state.shares.hosted.get(&id).is_some_and(|hosted| hosted.invite.is_some());
        let old_room = state.shares.hosted.get_mut(&id).and_then(|hosted| hosted.stop_invite(now, Some(&*engine)));
        // Announced now, not with the new link: when the new room cannot be had, the host must still see the old link off.
        if had_link {
            changed(&mut state, vec![id.clone()]);
        }
        (engine, creating, turned_off, old_room)
    };
    if let Some(old_room) = old_room {
        engine.runtime.block_on(old_room.finished(ROOM_RELEASE_WAIT));
    }

    let room = open_room(&engine, &config, &settings.code_server, link)?;

    let mut state = inner.state();
    let now = state.shares.now();
    let refusal = match state.shares.hosted.get(&id) {
        _ if state.shares.turned_off != turned_off => Some(sharing_off_meanwhile()),
        None => Some(not_found(&id)),
        Some(hosted) => hosted.refuse_invite(&id, false).map(conflict),
    };
    if let Some(refusal) = refusal {
        return Err(refusal);
    }
    let invite = start_invite_host(&state, &engine, room, input.role.unwrap_or_default(), link, &id, now)?;
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    hosted.invite = Some(invite);
    publish_all(&mut state, [id.clone()]);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

/// How long a replacing link waits for the old room to go back to the code server. The new room is made after that, wait or no wait.
const ROOM_RELEASE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// `share.link`: the one op that answers the link's secret. Views, lists and events carry the link's state and never this text.
fn link_text(state: &State, input: &ShareRef) -> Result<ShareLinkOut, RpcError> {
    let id = own_id(&input.share).to_owned();
    let hosted = state.shares.hosted.get(&id).ok_or_else(|| not_found(&id))?;
    if hosted.ended.is_some() {
        return Err(conflict(format!("share {id} has ended")));
    }
    let link = hosted.invite.as_ref().ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("share {id} has no invite link")).hint("ktrl share invite <share> --link-uses 4 makes one"))?;
    Ok(ShareLinkOut { link: link.text() })
}

/// `share.uninvite`: the link stops letting guests in, and the guests that asked by it and wait are denied. The task keeps the room, so a guest
/// that knocks later hears that the link is off.
fn uninvite(state: &mut State, input: &ShareRef) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let now = state.shares.now();
    let engine = state.shares.engine.clone();
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    if hosted.ended.is_some() {
        return Err(conflict(format!("share {id} has ended")));
    }
    if hosted.uninvite(now, engine.as_deref()) {
        changed(state, vec![id.clone()]);
    }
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

/// The newest decisions `share.show` lists.
const SHOWN_DECISIONS: usize = 200;

fn show(state: &State, input: &ShareRef) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share);
    let mut view = state.shares.view(id).ok_or_else(|| not_found(id))?;
    view.decisions = state.sessions.share_decisions(LOCAL, Some(id), None, SHOWN_DECISIONS).unwrap_or_default().into_iter().map(decision_view).collect();
    Ok(view)
}

/// `share.decisions`: the durable log, so it answers for a share that ended or a daemon that restarted. A store that fails to read is an error: an
/// empty list would read as "nobody decided anything".
fn decisions(state: &State, input: &ShareDecisionsIn) -> Result<ShareDecisionsOut, RpcError> {
    let rows = state
        .sessions
        .share_decisions(LOCAL, input.share.as_deref().map(own_id), input.session.as_deref().map(own_id), input.limit())
        .map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot read the share decision log: {e}")))?;
    Ok(ShareDecisionsOut { decisions: rows.into_iter().map(decision_view).collect() })
}

fn decider_kind(word: &str) -> ShareDeciderKind {
    match word {
        "agent" => ShareDeciderKind::Agent,
        "unverified" => ShareDeciderKind::Unverified,
        "person" => ShareDeciderKind::Person,
        "role" => ShareDeciderKind::Role,
        _ => ShareDeciderKind::Other,
    }
}

fn decision_view(row: sessions::share_decisions::ShareDecisionRow) -> ShareDecision {
    ShareDecision {
        machine: row.machine,
        share: row.share,
        session: row.session,
        agent: row.agent,
        conversation: row.conversation,
        guest: row.guest,
        guest_name: row.guest_name,
        proposal: row.proposal,
        digest: row.digest,
        text_len: row.text_len,
        decision: if row.decision == "approved" { ProposalState::Approved } else { ProposalState::Rejected },
        decided_by: ShareDecider { kind: decider_kind(&row.decided_kind), name: row.decided_by },
        on_behalf_of: row.on_behalf_of,
        decided_at: row.decided_at,
        item: row.item,
        guest_role: row.guest_role.as_deref().map(role_of_word),
        kind: ShareDecisionKind::Message,
        tool: None,
        outcome: None,
    }
}

/// A role word the log kept. A word this build does not know reads as a participant, the default, so a newer log never fails to list.
fn role_of_word(word: &str) -> ShareRole {
    match word {
        "viewer" => ShareRole::Viewer,
        "editor" => ShareRole::Editor,
        _ => ShareRole::Participant,
    }
}

/// Writes the decision just made on proposal `proposal` to the sessions store. A failed write is logged and does not undo the decision: the
/// proposal is approved in memory already, and a refused approval would leave the host unable to act on a guest's words.
/// Logs an Editor's message that reached the agent as row `item` (`super::editor_wrote`).
pub(super) fn log_written(state: &mut State, id: &str, proposal: &str, item: &str) {
    log_decision(state, id, proposal, None);
    if let Err(e) = state.sessions.set_share_decision_item(LOCAL, id, proposal, item) {
        tracing::warn!("cannot log the row proposal {proposal} became: {e}");
    }
}

/// Logs that the host took an Editor's queued message out before it reached the agent (`super::editor_taken_out`).
pub(super) fn log_rejected(state: &mut State, id: &str, proposal: &str) {
    log_decision(state, id, proposal, None);
}

fn log_decision(state: &mut State, id: &str, proposal: &str, on_behalf_of: Option<&str>) {
    let Some(row) = state.shares.hosted.get(id).and_then(|hosted| hosted.decision_row(proposal, on_behalf_of)) else { return };
    if let Err(e) = state.sessions.record_share_decision(&row) {
        tracing::warn!("cannot log the decision on proposal {proposal} of share {id}: {e}");
    }
}

/// `share.create` on a conversation that has a share answers that share, unless the call names a role the share's code does not give:
/// only a new code can, and answering would hand out the old one as if it gave that role.
fn existing_share(state: &State, key: &ConvKey, role: Option<ShareRole>, link: bool) -> Option<Result<ShareView, RpcError>> {
    let hosted = state.shares.active().find(|hosted| hosted.is_for(key))?;
    if link {
        return Some(Err(
            conflict(format!("this conversation is already shared as {}, and a link needs a new invite", hosted.id)).hint(format!("ktrl share invite {} --link-uses 4 makes the link", hosted.id))
        ));
    }
    let Some(role) = role.filter(|role| hosted.code.is_none() || hosted.code_role != *role) else { return Some(Ok(hosted.view(state.shares.now()))) };
    Some(Err(conflict(format!("this conversation is already shared as {}, and its code does not make a {}", hosted.id, role.word())).hint(format!(
        "ktrl share invite {} --role {} gives a new code once the current one is used or off",
        hosted.id,
        role.word()
    ))))
}

pub(super) fn conflict(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Conflict, message)
}

/// Lets a requesting guest in: it gets the welcome and the conversation as it stands, and every row after.
fn allow(state: &mut State, input: &ShareGuestIn) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let host = state.user.clone();
    let now = state.shares.now();
    let hosted = state.shares.hosted.get(&id).ok_or_else(|| not_found(&id))?;
    if hosted.ended.is_some() {
        return Err(conflict(format!("share {id} has ended")));
    }
    let key = ConvKey::new(&hosted.session, &hosted.agent);
    let (items, status) = crate::conversation::items_and_status(state, &key).ok_or_else(|| conflict("the conversation is gone"))?;
    let sources = crate::conversation::image_sources(state, &key, &items);
    let run = super::answers::run_of(state, &key);

    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    hosted.note_run(run.as_deref());
    if hosted.guest_link_used_up(input.guest) {
        return Err(conflict(format!("the invite link of share {id} let in all its guests already")).hint("ktrl share deny turns this guest away; share.invite makes a new link"));
    }
    if hosted.guest_link_dead(input.guest, now) {
        return Err(conflict(format!("the invite link this guest came by is off, out of time or replaced, so share {id} does not let it in"))
            .hint("ktrl share deny turns this guest away; share.invite makes a new link"));
    }
    let (program, ends_at, history, about) = (hosted.program.clone(), hosted.ends_at, hosted.history, hosted.about());
    let can = hosted.guests.iter().find(|g| g.id == input.guest).map(|g| hosted.can_for(g)).unwrap_or_default();
    let guest = hosted
        .guests
        .iter_mut()
        .find(|g| g.id == input.guest)
        .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("share {id} has no guest {}", input.guest)).hint("ktrl share show lists the guests"))?;
    if guest.out.is_none() || guest.state != ShareGuestState::Requesting {
        return Err(conflict(format!("guest {} of share {id} is not asking to join", input.guest)).hint("ktrl share show says where each guest stands"));
    }
    if !history {
        guest.shown_after = Some(u64::try_from(crate::now_ms()).unwrap_or(0));
    }
    let hosted = state.shares.hosted.get(&id).ok_or_else(|| not_found(&id))?;
    let guest = hosted.guests.iter().find(|g| g.id == input.guest).ok_or_else(|| not_found(&id))?;
    let out = guest.out.as_ref().ok_or_else(|| not_found(&id))?;
    let rows = items.iter().filter(|item| guest.shows(item)).map(|item| hosted.row(item)).collect();
    let role = guest.role;
    out.push(HostMsg::Welcome {
        version: PROTOCOL_VERSION,
        host,
        agent: program,
        ends_at,
        you: GuestId(guest.id),
        share: id.clone(),
        role: Some(roles::wire_role(role)),
        can,
        level: hosted.wire_level(),
    });
    out.push(about);
    out.push_snapshot(rows, Status { working: working(status) });
    for item in items.iter().filter(|item| guest.shows(item)) {
        super::queue_images(out, item, &sources);
    }
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    let guest = hosted.guests.iter_mut().find(|g| g.id == input.guest).ok_or_else(|| not_found(&id))?;
    guest.state = ShareGuestState::Allowed;
    let room = guest.from_link.clone();
    guest.proposals_from = if history { 0 } else { hosted.next_proposal };
    guest.chat_from = if history { 0 } else { hosted.chat_count };
    guest.threads_from = if history { 0 } else { hosted.threads.held().started() };
    hosted.working = working(status);
    hosted.link_guest_allowed(room.as_deref());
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
    if guest.out.is_none() || guest.state != ShareGuestState::Requesting {
        return Err(conflict(format!("guest {} of share {id} is not asking to join", input.guest)).hint("ktrl share show says where each guest stands"));
    }
    hosted.deny_requesting(input.guest, now, engine.as_deref());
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
    hosted.write_sends_again(now);
    changed(state, vec![id.clone()]);
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

/// `share.role`: sets what a guest may do. One lock hold checks the guest, changes the role and tells the guest, so a proposal that arrives
/// after the call is judged by the new role. Lowering to viewer drops what the guest has waiting: the host never sees a card from a guest it
/// has set to read only. Raising a role releases nothing that already waits. A guest that has no welcome yet (requesting) reads its role from
/// the welcome that `share.allow` sends, so it gets no separate frame.
///
/// `straight_to_agent` is the host's yes to editors' messages going straight to the agent in every mode, which only a person gives
/// (`person_says_yes`).
fn set_role(inner: &Arc<Inner>, caller: Option<&Caller>, input: &ShareRoleIn) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let mut state = inner.state();
    let yes = if input.straight_to_agent { Some(person_says_yes(&state, caller)?) } else { None };
    // The socket's edge wrote `by` (`server::vouch_for_caller`); a call made inside this daemon has none and is read here.
    let by = input.by.clone().unwrap_or_else(|| decider(&state, caller, None).0);
    let host = state.user.clone();
    let now = state.shares.now();
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    let first_yes = yes.is_some() && !hosted.has_editor_yes();
    hosted.set_role(input.guest, input.role, by.clone(), yes, now, &host)?;
    tracing::info!(share = %id, guest = input.guest, role = input.role.word(), by_kind = by.kind.word(), by = %by.name, "a guest's role was set");
    if first_yes {
        tracing::info!(share = %id, by = %by.name, "the host said yes to editors' messages going straight to the agent in every mode");
    }
    changed(&mut state, vec![id.clone()]);
    let view = state.shares.view(&id).ok_or_else(|| not_found(&id));
    let key = state.shares.hosted.get(&id).map(|hosted| ConvKey::new(&hosted.session, &hosted.agent));
    drop(state);
    if let Some(key) = key.filter(|_| input.role.word() == "editor") {
        crate::conversation::start_host_probe(inner, &key);
    }
    view
}

/// `share.typing`: the host's own typing ping. The guests hear who types when that changes, and the host's app reads the guests' from
/// `ShareGuest.typing`. Nothing is stored.
fn typing(state: &mut State, input: &ShareTypingIn) -> Result<ShareTypingOut, RpcError> {
    let id = own_id(&input.share).to_owned();
    let now = state.shares.now();
    let host = state.user.clone();
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    if hosted.ended.is_some() {
        return Err(conflict(format!("share {id} has ended")));
    }
    if hosted.host_typing(now, input.on, &host) {
        changed(state, vec![id]);
    }
    Ok(ShareTypingOut {})
}

/// `share.chat`: the host's own line. The agent never reads it: it goes to the guests and the share's memory only.
fn chat(state: &mut State, input: ShareChatIn) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let now = state.shares.now();
    let host = state.user.clone();
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    if hosted.ended.is_some() {
        return Err(conflict(format!("share {id} has ended")));
    }
    match hosted.host_chat(now, &host, input.text) {
        Ok(()) => {}
        Err(chat::HostChatRefused::Invalid) => return Err(RpcError::new(ErrorKind::Invalid, format!("the line is empty or over {} bytes", ::share::wire::MAX_CHAT_BYTES))),
        Err(chat::HostChatRefused::TooFast) => return Err(conflict("the host sends chat lines too fast").hint("wait a few seconds")),
    }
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

/// Whether a call named a session of this machine without proving it. `KTRLR_SESSION` without a valid `KTRLR_TOKEN` is a claim and nothing more.
/// A call that named no session (the app, a shell outside any session) is not one: it has nothing to prove. A relayed call is not one either:
/// this daemon has no way to read whether the hub that sent it checked the token.
fn names_a_session_without_proof(caller: Option<&Caller>) -> bool {
    caller.is_some_and(|caller| !caller.verified && caller.foreign_machine.is_none())
}

/// What an agent is called on a card: its program and the session it runs in, `claude in Fix login (s-1a2b3c)`.
fn agent_label(state: &State, author: &::memories::Author) -> String {
    let place = match state.sessions.get(&author.session) {
        Ok(session) if !session.name.trim().is_empty() => format!("{} ({})", session.name.trim(), session.id),
        _ => author.session.clone(),
    };
    match (author.agent.is_empty(), place.is_empty()) {
        (true, _) => crate::memories::label(author),
        (false, true) => author.agent.clone(),
        (false, false) => format!("{} in {place}", author.agent),
    }
}

/// Who a call from `caller` is, as `memory.approve` records an approver: an agent session that proved itself by its label, a call that named
/// no session as a person, and a call that named a session without its token as unverified. A session another machine relayed is an agent.
///
/// `on_behalf_of` is for the app, which forwards an agent's call: a caller that names no session may name the agent it acts for and is
/// then recorded as that agent. It only ever turns a person into an agent: a verified or relayed session is recorded as itself, whatever it
/// names, and a caller that names a session without proof stays unverified.
///
/// The second answer is the name for the log's `on_behalf_of` column: the one the call gave, when it was used or when an unverified caller
/// gave it (so the log shows the claim). A verified or relayed session and a person log none.
pub(super) fn decider(state: &State, caller: Option<&Caller>, on_behalf_of: Option<&ShareDecider>) -> (ShareDecider, Option<String>) {
    let author = crate::memories::caller_author(state, caller);
    let relayed = caller.is_some_and(|caller| caller.foreign_machine.is_some());
    if author.kind != ::memories::AuthorKind::Human || relayed {
        return (ShareDecider { kind: ShareDeciderKind::Agent, name: agent_label(state, &author) }, None);
    }
    let named = on_behalf_of.filter(|by| by.kind == ShareDeciderKind::Agent).and_then(|by| clean_decider_name(&by.name));
    if names_a_session_without_proof(caller) {
        return (ShareDecider { kind: ShareDeciderKind::Unverified, name: crate::memories::label(&author) }, named);
    }
    if let Some(name) = named {
        return (ShareDecider { kind: ShareDeciderKind::Agent, name: name.clone() }, Some(name));
    }
    (ShareDecider { kind: ShareDeciderKind::Person, name: if author.user.is_empty() { crate::memories::label(&author) } else { author.user } }, None)
}

/// Who a call that is no `share.approve` or `share.reject` but still decides a proposal is recorded as: the same rule, with no name given.
pub(crate) fn caller_decider(state: &State, caller: Option<&Caller>) -> ShareDecider {
    decider(state, caller, None).0
}

/// The person who says yes to editors' messages going straight to the agent in every mode (Hayden, #430). An agent session's call, a
/// relayed one, an unverified claim and an app call on an agent's behalf are refused: the yes lets a guest act on this computer as the host,
/// so only a person gives it. This is the one place that decides it; `share.role` asks here, and so does a hub before it forwards the yes
/// (`machines::route`), since the machine it forwards to reads the hub's link as a person.
///
/// It goes against "every op is open to agents" (AGENTS.md) on purpose, for this one input: the role itself stays open to agents.
pub(crate) fn person_says_yes(state: &State, caller: Option<&Caller>) -> Result<ShareDecider, RpcError> {
    let (by, _) = decider(state, caller, None);
    if by.kind != ShareDeciderKind::Person {
        return Err(conflict("only a person at the host can let an Editor's messages go straight to the agent")
            .hint("make the guest an Editor without straight_to_agent: its messages wait for approval while the agent does not ask"));
    }
    Ok(by)
}

/// The `on_behalf_of` a hub sends with a `share.approve` or `share.reject` it forwards: the remote cannot see this daemon's caller and would
/// record a person. The hub says who it is by the rule `decider` applies to the same call here, with this machine's name added to the
/// agents it vouches for. A name the app gave is passed on as it is, as the hub would have recorded it. A person is none: the remote records one.
///
/// An unverified claim goes as an agent named `unverified <session> (<hub>)`: the remote has no way to read a claim, so it records an agent.
pub(crate) fn forwarded_decider(state: &State, caller: Option<&Caller>, on_behalf_of: Option<&ShareDecider>, hub: &str) -> Option<ShareDecider> {
    let (by, given) = decider(state, caller, on_behalf_of);
    let name = match (by.kind, given) {
        (ShareDeciderKind::Person | ShareDeciderKind::Role | ShareDeciderKind::Other, _) => return None,
        (ShareDeciderKind::Agent, Some(given)) => given,
        (ShareDeciderKind::Agent, None) => labelled_with_hub("", &by.name, hub).unwrap_or_else(|| format!("agent ({hub})")),
        (ShareDeciderKind::Unverified, _) => labelled_with_hub("unverified ", &by.name, hub).unwrap_or_else(|| format!("unverified ({hub})")),
    };
    Some(ShareDecider { kind: ShareDeciderKind::Agent, name })
}

/// `prefix label (hub)` within the name limit. Only the label is cut: a name that lost its hub would hide which machine vouched for it.
fn labelled_with_hub(prefix: &str, label: &str, hub: &str) -> Option<String> {
    let suffix = format!(" ({hub})");
    let room = ::share::wire::MAX_NAME_CHARS.saturating_sub(prefix.chars().count() + suffix.chars().count());
    let label: String = label.trim().chars().take(room).collect();
    clean_decider_name(&format!("{prefix}{}{suffix}", label.trim_end()))
}

/// A name a call gives for the agent it acts for, as the log may keep it: cut to the guest-name limit, and none when it holds nothing or
/// characters that restyle the line it is shown on.
fn clean_decider_name(name: &str) -> Option<String> {
    ::share::wire::clean_name(&name.trim().chars().take(::share::wire::MAX_NAME_CHARS).collect::<String>())
}

/// `share.approve`: the one path from a guest's words to the host's agent.
///
/// First the checks that can fail before anything is queued or written: the proposal still waits, its guest is still in, and the
/// conversation can take a message. A failure there leaves the proposal waiting. Then, under the state lock, the checks run again and the
/// proposal turns approved, so nothing that runs after it (a second approve, a withdraw, a leave, the end of the share) finds it waiting.
/// Only then is the text sent, off the lock, as a plain message (`conversation::send_approved`). From that moment the proposal stays
/// approved whatever happens: an error may come after the agent got the message, and sending it again would put it there twice.
fn approve(inner: &Arc<Inner>, caller: Option<&Caller>, input: &ShareProposalRef) -> Result<ShareView, RpcError> {
    approve_core(inner, Decide::Host { caller, on_behalf_of: input.on_behalf_of.as_ref() }, &input.share, &input.proposal, input.digest.as_deref())
}

/// Who makes an approval and what is checked for it, under the same state lock hold that turns the proposal approved.
enum Decide<'a> {
    /// The host or an agent of the host, by an `share.approve` call.
    Host { caller: Option<&'a Caller>, on_behalf_of: Option<&'a ShareDecider> },
    /// The daemon's own rule for an Editor (`approve_by_role`).
    Role,
}

/// The second way a guest's words reach the agent, and the only one that no person or agent session asked for: the message of an allowed Editor,
/// while the agent asks the host before it changes anything. It runs the same steps as `approve`. Under the lock it also checks, besides the guest
/// being an Editor and allowed in, that the brake holds right now and that the message would not wait in a queue (so a mode switch cannot leave
/// it behind). If any check fails the proposal stays waiting as an ordinary card, `by_role` is cleared and `declined` says why. A host
/// that approved the proposal first wins: this finds it not waiting and sends nothing.
pub(super) fn approve_by_role(inner: &Arc<Inner>, share: &str, proposal: &str) -> Result<ShareView, RpcError> {
    let key = {
        let state = inner.state();
        state.shares.hosted.get(own_id(share)).map(|hosted| ConvKey::new(&hosted.session, &hosted.agent))
    };
    if let Some(key) = key {
        crate::conversation::refresh_codex_host(inner, &key);
    }
    let result = approve_core(inner, Decide::Role, share, proposal, None);
    if let Err(error) = &result {
        let id = own_id(share);
        let mut state = inner.state();
        if state.shares.hosted.get_mut(id).is_some_and(|hosted| hosted.decline_by_role(proposal, error.message.clone())) {
            changed(&mut state, vec![id.to_owned()]);
        }
    }
    result
}

/// What the role worker does for one item. A failure is already on the share for the host to read, so nothing is returned.
pub(super) fn role_work(inner: &Arc<Inner>, work: RoleWork) {
    match work {
        RoleWork::Approve { share, proposal } => {
            if let Err(error) = approve_by_role(inner, &share, &proposal) {
                tracing::info!(share = %share, proposal = %proposal, "an Editor's message was not sent by role: {}", error.message);
            }
        }
        RoleWork::Stop { share, guest } => stop_by_role(inner, &share, guest),
        RoleWork::Restore(key) => super::skip::restore_owed(inner, &key),
        RoleWork::Answer(work) => super::answers::answer_by_role(inner, *work),
    }
}

/// Stops the share's agent for an Editor. The guest's role is read under the lock, and the stop runs off it.
fn stop_by_role(inner: &Arc<Inner>, share: &str, guest: u8) {
    let target = {
        let state = inner.state();
        let Some(hosted) = state.shares.hosted.get(share).filter(|hosted| hosted.may_stop(guest)) else { return };
        crate::conversation::still_holds(&state, &hosted.session, &hosted.agent, hosted.conversation.as_deref()).ok().map(|()| (hosted.session.clone(), hosted.agent.clone()))
    };
    if let Some((session, agent)) = target
        && let Err(error) = crate::conversation::interrupt(inner, &session, Some(&agent))
    {
        tracing::info!(share = %share, guest, "an Editor's stop did not reach the agent: {}", error.message);
    }
}

/// What the role worker may send for proposal `proposal`, checked under the state lock: the Editor is still allowed in, and either a person
/// at the host said yes for the share, or the agent asks before it changes anything and would take the message now. Without the yes a
/// message that waited in a queue could go after a mode switch, so it stays a card instead. With it the message queues like the host's own,
/// under a ticket that a lowered role takes back (`Hosted::take_back_tickets`). The second answer says whether the yes let it through.
pub(super) fn role_may_send(state: &State, id: &str, proposal: &str, key: &ConvKey) -> Result<(ShareDecider, bool), RpcError> {
    let hosted = state.shares.hosted.get(id).ok_or_else(|| not_found(id))?;
    let by = hosted.role_decider(proposal)?;
    if hosted.has_editor_yes() {
        return Ok((by, true));
    }
    if let Err(why) = crate::conversation::brake(state, key) {
        return Err(conflict(why));
    }
    if crate::conversation::send_would_wait(state, key) {
        return Err(conflict("the agent would hold the message until its turn ends"));
    }
    Ok((by, false))
}

fn approve_core(inner: &Arc<Inner>, by: Decide, share: &str, proposal: &str, digest: Option<&str>) -> Result<ShareView, RpcError> {
    let id = own_id(share).to_owned();
    let (session, agent, conversation) = {
        let state = inner.state();
        let hosted = state.shares.hosted.get(&id).ok_or_else(|| not_found(&id))?;
        hosted.approvable(&id, proposal, digest)?;
        (hosted.session.clone(), hosted.agent.clone(), hosted.conversation.clone())
    };
    crate::conversation::can_take_message(inner, &session, &agent)?;
    if matches!(by, Decide::Role)
        && let Some(hook) = &inner.options.before_role_decide
    {
        hook();
    }
    let mut straight = None;
    let (text, through) = {
        let mut state = inner.state();
        let (decided_by, on_behalf_of) = match by {
            Decide::Host { caller, on_behalf_of } => decider(&state, caller, on_behalf_of),
            Decide::Role => {
                let (by, yes) = role_may_send(&state, &id, proposal, &ConvKey::new(&session, &agent))?;
                straight = Some(yes);
                (by, None)
            }
        };
        crate::conversation::still_holds(&state, &session, &agent, conversation.as_deref())?;
        let now = state.shares.now();
        let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
        let text = hosted.decide_checked(&id, proposal, digest, now, ProposalState::Approved, decided_by)?;
        // An Editor's message is logged when it reaches the agent (`editor_wrote`): until then a lowered role takes it back.
        let through = match straight {
            // A send of threads goes under a ticket, which tells when it is written: only then are its threads sent.
            None => match hosted.ticket_for_approved(proposal) {
                Some(ticket) => crate::conversation::LetThrough::Yes(ticket),
                None => crate::conversation::LetThrough::Person { share: id.clone(), proposal: proposal.to_owned() },
            },
            Some(yes) => {
                let ticket = hosted.new_ticket(proposal).ok_or_else(|| not_found(&id))?;
                if yes { crate::conversation::LetThrough::Yes(ticket) } else { crate::conversation::LetThrough::Brake(ticket) }
            }
        };
        if straight.is_none() {
            log_decision(&mut state, &id, proposal, on_behalf_of.as_deref());
        }
        (text, through)
    };
    let by_role = matches!(by, Decide::Role);
    if by_role && let Some(hook) = &inner.options.before_role_write {
        hook();
    }
    let sent = crate::conversation::send_approved(inner, &session, &agent, conversation.as_deref(), &text, &through);
    let mut state = inner.state();
    let mut failed_to_log = false;
    let finished = match (state.shares.hosted.get_mut(&id), through.ticket()) {
        (Some(hosted), None) => hosted.finish_approval(proposal, sent),
        // Written (`editor_wrote` did the rest) or waiting in the queue under its ticket.
        (Some(_), Some(_)) if sent.is_ok() => Ok(()),
        // The ticket was taken back: the proposal is a card again, or dropped.
        (Some(hosted), Some(ticket)) if !hosted.holds_ticket(ticket) => sent.map(|_| ()),
        (Some(hosted), Some(ticket)) => {
            hosted.drop_ticket(ticket);
            failed_to_log = by_role;
            hosted.finish_approval(proposal, sent)
        }
        (None, _) => sent.map(|_| ()),
    };
    if failed_to_log {
        log_decision(&mut state, &id, proposal, None);
    }
    let item = state.shares.hosted.get(&id).and_then(|hosted| hosted.item_of(proposal));
    if let Some(item) = item
        && let Err(e) = state.sessions.set_share_decision_item(LOCAL, &id, proposal, &item)
    {
        tracing::warn!("cannot log the row proposal {} became: {e}", proposal);
    }
    changed(&mut state, vec![id.clone()]);
    finished?;
    state.shares.view(&id).ok_or_else(|| not_found(&id))
}

/// `share.reject`: the proposal turns rejected and the guests hear it. Nothing is sent.
fn reject(inner: &Arc<Inner>, caller: Option<&Caller>, input: &ShareProposalRef) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let mut state = inner.state();
    let (by, on_behalf_of) = decider(&state, caller, input.on_behalf_of.as_ref());
    let now = state.shares.now();
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(|| not_found(&id))?;
    hosted.decide_checked(&id, &input.proposal, input.digest.as_deref(), now, ProposalState::Rejected, by)?;
    log_decision(&mut state, &id, &input.proposal, on_behalf_of.as_deref());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_call_that_names_a_local_session_without_its_token_is_unverified() {
        let free = Caller::free("s-1");
        assert!(names_a_session_without_proof(Some(&free)), "a session id with no token is a claim");
        assert!(!names_a_session_without_proof(Some(&Caller { verified: true, ..free.clone() })), "a token proves it");
        assert!(!names_a_session_without_proof(None), "the app and a shell outside any session name nothing");
        assert!(!names_a_session_without_proof(Some(&Caller { foreign_machine: Some("box".into()), ..free })), "a relayed call is the hub's claim: it is recorded as an agent");
    }

    fn who(caller: Option<&Caller>, on_behalf_of: Option<ShareDecider>) -> (ShareDecider, Option<String>) {
        let state = State::new(ktrlr_tasks::TaskStore::open_in_memory().unwrap(), sessions::SessionStore::open_in_memory().unwrap(), crate::RunStore::open_in_memory().unwrap());
        decider(&state, caller, on_behalf_of.as_ref())
    }

    fn agent_named(name: &str) -> Option<ShareDecider> {
        Some(ShareDecider { kind: ShareDeciderKind::Agent, name: name.into() })
    }

    #[test]
    fn on_behalf_of_is_logged_only_for_the_name_it_gave_or_a_claim_that_stays_unverified() {
        let (by, logged) = who(None, agent_named(" claude "));
        assert_eq!((by.kind, by.name.as_str(), logged.as_deref()), (ShareDeciderKind::Agent, "claude", Some("claude")), "the app forwards an agent's call");

        let claimant = Caller::free("s-1");
        let (by, logged) = who(Some(&claimant), agent_named("claude"));
        assert_eq!((by.kind, logged.as_deref()), (ShareDeciderKind::Unverified, Some("claude")), "a session id with no token stays unverified and the name is only a note");

        let verified = Caller { verified: true, ..Caller::free("s-1") };
        let (by, logged) = who(Some(&verified), agent_named("somebody-else"));
        assert_eq!((by.kind, logged), (ShareDeciderKind::Agent, None), "a verified session is itself, so the name was not used");

        let (by, logged) = who(None, Some(ShareDecider { kind: ShareDeciderKind::Person, name: "hayden".into() }));
        assert_eq!((by.kind, logged), (ShareDeciderKind::Person, None));
        let (by, logged) = who(None, agent_named("   "));
        assert_eq!((by.kind, logged), (ShareDeciderKind::Person, None));
    }

    fn forwarded(caller: Option<&Caller>, on_behalf_of: Option<ShareDecider>) -> Option<(ShareDeciderKind, String)> {
        let state = State::new(ktrlr_tasks::TaskStore::open_in_memory().unwrap(), sessions::SessionStore::open_in_memory().unwrap(), crate::RunStore::open_in_memory().unwrap());
        forwarded_decider(&state, caller, on_behalf_of.as_ref(), "mac").map(|by| (by.kind, by.name))
    }

    #[test]
    fn only_a_person_shows_more_and_an_agent_a_claim_a_relay_or_a_forwarded_call_is_refused() {
        let state = State::new(ktrlr_tasks::TaskStore::open_in_memory().unwrap(), sessions::SessionStore::open_in_memory().unwrap(), crate::RunStore::open_in_memory().unwrap());
        let verified = Caller { verified: true, ..Caller::free("s-1") };
        let relayed = Caller { foreign_machine: Some("box".into()), ..Caller::free("s-1") };
        for (caller, behalf, what) in [
            (Some(verified), None, "an agent session"),
            (Some(Caller::free("s-1")), None, "an unverified claim"),
            (Some(relayed), None, "a call relayed from another machine"),
            (None, agent_named("claude"), "an app call on an agent's behalf"),
        ] {
            let refused = crate::share::person_shows_more(&state, caller.as_ref(), behalf.as_ref()).unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Conflict, "{what}");
        }
        crate::share::person_shows_more(&state, None, None).unwrap();
    }

    #[test]
    fn only_a_person_says_the_yes_and_an_agent_a_claim_or_a_relay_is_refused() {
        let state = State::new(ktrlr_tasks::TaskStore::open_in_memory().unwrap(), sessions::SessionStore::open_in_memory().unwrap(), crate::RunStore::open_in_memory().unwrap());
        let verified = Caller { verified: true, ..Caller::free("s-1") };
        let relayed = Caller { foreign_machine: Some("box".into()), ..Caller::free("s-1") };
        for (caller, what) in [(verified, "an agent session"), (Caller::free("s-1"), "an unverified claim"), (relayed, "a call relayed from another machine")] {
            let refused = person_says_yes(&state, Some(&caller)).unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Conflict, "{what}");
            assert!(refused.message.contains("only a person"), "{what}: {refused}");
        }
        assert_eq!(person_says_yes(&state, None).unwrap().kind, ShareDeciderKind::Person, "the app and a shell outside any session are a person");
    }

    #[test]
    fn a_hub_says_who_its_caller_is_to_a_remote_that_sees_none() {
        let verified = Caller { verified: true, ..Caller::free("s-1") };
        let (kind, name) = forwarded(Some(&verified), None).expect("a verified session is an agent");
        assert_eq!(kind, ShareDeciderKind::Agent);
        assert!(name.ends_with(" (mac)") && name.contains("s-1"), "{name}");

        let (_, name) = forwarded(Some(&verified), agent_named("somebody-else")).unwrap();
        assert!(!name.contains("somebody-else"), "a verified session is itself, as decider records it: {name}");

        let (kind, name) = forwarded(Some(&Caller::free("s-2")), agent_named("claude")).unwrap();
        assert_eq!((kind, name.as_str()), (ShareDeciderKind::Agent, "unverified s-2 (mac)"), "the remote cannot read a claim, so it is an agent named as one");

        let (kind, name) = forwarded(None, agent_named(" claude ")).unwrap();
        assert_eq!((kind, name.as_str()), (ShareDeciderKind::Agent, "claude"), "the app's agent is passed on as the hub would record it");

        assert_eq!(forwarded(None, None), None, "a person stays a person on the remote");
        assert_eq!(forwarded(None, agent_named("  ")), None);
    }

    #[test]
    fn a_long_session_name_is_cut_before_the_hub_that_vouches_for_it() {
        let long = Caller { verified: true, ..Caller::free("s".repeat(80)) };
        let (_, name) = forwarded(Some(&long), None).unwrap();
        assert!(name.ends_with(" (mac)") && name.chars().count() <= ::share::wire::MAX_NAME_CHARS, "{name}");

        let claim = Caller::free("s".repeat(80));
        let (_, name) = forwarded(Some(&claim), None).unwrap();
        assert!(name.starts_with("unverified ") && name.ends_with(" (mac)") && name.chars().count() <= ::share::wire::MAX_NAME_CHARS, "{name}");
    }

    #[test]
    fn a_name_for_on_behalf_of_is_cut_and_one_that_restyles_its_line_is_dropped() {
        let long = "a".repeat(200);
        assert_eq!(clean_decider_name(&long).map(|name| name.chars().count()), Some(::share::wire::MAX_NAME_CHARS));
        assert_eq!(clean_decider_name("claude\u{202e}"), None);
        assert_eq!(clean_decider_name("two\nlines"), None);
    }

    #[test]
    fn a_decision_row_reads_back_as_the_decision_the_host_made() {
        let row = sessions::share_decisions::ShareDecisionRow {
            machine: "local".into(),
            share: "sh-1".into(),
            session: "s-1".into(),
            agent: "claude".into(),
            conversation: None,
            guest: 2,
            guest_name: "Alex Kim".into(),
            proposal: "p1".into(),
            digest: "d".into(),
            text_len: 4,
            decision: "rejected".into(),
            decided_kind: "unverified".into(),
            decided_by: "s-9".into(),
            on_behalf_of: None,
            decided_at: 7,
            item: None,
            guest_role: Some("viewer".into()),
        };
        let view = decision_view(row);
        assert_eq!((view.decision, view.decided_by.kind, view.decided_by.name.as_str()), (ProposalState::Rejected, ShareDeciderKind::Unverified, "s-9"));
        assert_eq!(view.guest_role, Some(ShareRole::Viewer));
    }

    #[test]
    fn an_unknown_decider_word_reads_as_other_not_person() {
        assert_eq!(decider_kind("role"), ShareDeciderKind::Role, "the daemon's own rule is a kind of its own");
        assert_eq!(decider_kind("moderator"), ShareDeciderKind::Other);
        assert_eq!(decider_kind(""), ShareDeciderKind::Other);
        assert_eq!(decider_kind("person"), ShareDeciderKind::Person);
        assert_eq!(serde_json::from_str::<ShareDeciderKind>("\"moderator\"").unwrap(), ShareDeciderKind::Other, "a newer daemon's kind decodes");
        assert_eq!(ShareDeciderKind::Other.word(), "other");
    }
}
