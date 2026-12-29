//! The Share dialog: opened from a conversation's menu or the palette, it asks the opt-in first when the machine that hosts the
//! conversation has sharing off, then the form (how many guests, their role, how long the link works, when the share ends, whether guests
//! read what came before), then shows the invite link. A conversation that is shared already opens on its link, or on the form without the
//! share's own choices when no link is on. Every step goes through the `share.*` ops of the conversation's machine; the dialog holds no
//! sharing logic of its own.
//! The app makes links only. A share can still have a one-time code (`ktrl share create`, an older app or daemon), and the dialog shows it.
//! Esc cancels and Enter takes the primary action. After the link is made, Esc and Enter are Done: the share keeps waiting. Stop sharing
//! asks first, on its own card in the same dialog, so its keys never meet another dialog's.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::*;
use serde_json::{Value, json};

use crate::conversation_view::space;
use crate::new_session::Failure;
use crate::settings::{color as c, z};
use crate::sharing::people;
use crate::sharing::state::{CodeOff, Guest, GuestState, INVITE_SHOWN, Invite, InviteOff, MAX_GUESTS, Role, Share, ShareState};
use crate::ui::form::error_band;
use crate::ui::{self, Button, ButtonKind, Dialog, Icon, Select, SelectEvent, SelectItem, tokens};

/// What `share.settings` says about a machine.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub relay: String,
}

/// Where the dialog's answers come from. Every call blocks, so the dialog runs them on the background executor. Tests supply their own.
pub trait Backend: Send + Sync + 'static {
    /// `share.settings` with nothing to change.
    fn settings(&self, machine: &str) -> Result<Settings, Failure>;
    /// `share.settings` with `enabled` true.
    fn turn_on(&self, machine: &str) -> Result<(), Failure>;
    /// `share.create`; the share it made.
    fn create(&self, input: Value) -> Result<Share, Failure>;
    /// `share.stop` by qualified id.
    fn stop(&self, share: &str) -> Result<(), Failure>;
    /// `share.allow` or `share.deny` for one guest of a share, by qualified id.
    fn answer(&self, share: &str, guest: u8, allow: bool) -> Result<(), Failure>;
    /// `share.invite` by qualified id: the share with a new invite link for guests who join with `role`.
    fn invite(&self, share: &str, role: Role, link: LinkAsk) -> Result<Share, Failure>;
    /// `share.uninvite` by qualified id.
    fn uninvite(&self, share: &str) -> Result<(), Failure>;
    /// `share.link` by qualified id: the invite link's text, read only to put it on the clipboard. An answer with no link is a failure.
    fn link(&self, share: &str) -> Result<String, Failure>;
    /// The share as the app knows it now: guests who ask, a code used up or an end change it after `create` answered.
    fn current(&self, share: &str) -> Option<Share>;
    /// The share of a conversation that has not ended, as the app knows it. It reads memory only, so the UI thread may call it.
    fn shared(&self, session: &str, agent: &str) -> Option<Share>;
}

pub struct DaemonBackend;

impl DaemonBackend {
    fn share_of(reply: &Value) -> Result<Share, Failure> {
        let mut view = reply.clone();
        crate::daemon::own_ids(&mut view);
        serde_json::from_value::<Share>(view).map(|share| share.anchored(Instant::now())).map_err(|e| Failure {
            message: format!("The daemon's answer was not a share: {e}"),
            hint: String::new(),
            op_id: None,
        })
    }
}

impl Backend for DaemonBackend {
    fn settings(&self, machine: &str) -> Result<Settings, Failure> {
        let reply = crate::daemon::call("share.settings", json!({ "machine": machine }))?;
        Ok(Settings { enabled: reply["enabled"].as_bool().unwrap_or(false), relay: reply["relay"].as_str().unwrap_or_default().to_owned() })
    }

    fn turn_on(&self, machine: &str) -> Result<(), Failure> {
        crate::daemon::call("share.settings", json!({ "machine": machine, "enabled": true }))?;
        Ok(())
    }

    fn create(&self, input: Value) -> Result<Share, Failure> {
        let reply = crate::daemon::call("share.create", input)?;
        Self::share_of(&reply)
    }

    fn stop(&self, share: &str) -> Result<(), Failure> {
        crate::daemon::call("share.stop", json!({ "share": share }))?;
        Ok(())
    }

    fn answer(&self, share: &str, guest: u8, allow: bool) -> Result<(), Failure> {
        crate::daemon::call(if allow { "share.allow" } else { "share.deny" }, json!({ "share": share, "guest": guest }))?;
        Ok(())
    }

    fn invite(&self, share: &str, role: Role, link: LinkAsk) -> Result<Share, Failure> {
        let reply = crate::daemon::call("share.invite", json!({ "share": share, "role": role.word(), "link": link.json() }))?;
        Self::share_of(&reply)
    }

    fn uninvite(&self, share: &str) -> Result<(), Failure> {
        crate::daemon::call("share.uninvite", json!({ "share": share }))?;
        Ok(())
    }

    fn link(&self, share: &str) -> Result<String, Failure> {
        let reply = crate::daemon::call("share.link", json!({ "share": share }))?;
        super::state::link_of(&reply).ok_or_else(|| Failure { message: "The daemon answered no link.".into(), hint: String::new(), op_id: None })
    }

    fn current(&self, share: &str) -> Option<Share> {
        crate::daemon::with_shares(|shares| shares.get(share).cloned())
    }

    fn shared(&self, session: &str, agent: &str) -> Option<Share> {
        crate::daemon::with_shares(|shares| shares.of_conversation(session, agent).cloned())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ends {
    #[default]
    OneHour,
    FourHours,
    Manual,
}

impl Ends {
    const ALL: [Ends; 3] = [Ends::OneHour, Ends::FourHours, Ends::Manual];

    fn wire(self) -> &'static str {
        match self {
            Ends::OneHour => "1h",
            Ends::FourHours => "4h",
            Ends::Manual => "manual",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Ends::OneHour => "In 1 hour",
            Ends::FourHours => "In 4 hours",
            Ends::Manual => "When I stop it",
        }
    }

    fn from_wire(word: &str) -> Option<Ends> {
        Ends::ALL.into_iter().find(|ends| ends.wire() == word)
    }
}

/// How long an invite link works.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LinkExpires {
    TenMinutes,
    #[default]
    OneHour,
    FourHours,
    WithShare,
}

impl LinkExpires {
    const ALL: [LinkExpires; 4] = [LinkExpires::TenMinutes, LinkExpires::OneHour, LinkExpires::FourHours, LinkExpires::WithShare];

    fn wire(self) -> &'static str {
        match self {
            LinkExpires::TenMinutes => "ten_minutes",
            LinkExpires::OneHour => "one_hour",
            LinkExpires::FourHours => "four_hours",
            LinkExpires::WithShare => "with_share",
        }
    }

    fn label(self) -> &'static str {
        match self {
            LinkExpires::TenMinutes => "10 minutes",
            LinkExpires::OneHour => "1 hour",
            LinkExpires::FourHours => "4 hours",
            LinkExpires::WithShare => "With the share",
        }
    }

    fn from_wire(word: &str) -> Option<LinkExpires> {
        LinkExpires::ALL.into_iter().find(|expires| expires.wire() == word)
    }
}

/// The invite link the host asked for: how many guests it lets in and when it stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkAsk {
    pub uses: u8,
    pub expires: LinkExpires,
}

impl LinkAsk {
    pub(crate) fn json(self) -> Value {
        json!({ "uses": self.uses, "expires": self.expires.wire() })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// The machine's settings are on their way.
    Checking,
    /// Sharing is off on the machine: it asks before it turns it on.
    OptIn {
        relay: String,
    },
    Form,
    /// The form for a share that is made and has no link that works: another link for it. The share's own choices are not asked again.
    Invite(Box<Share>),
    /// The share is made and shows its link, or its code when it has one.
    Made(Box<Share>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ShareDialogEvent {
    /// Cancel, Done or the scrim: the dialog goes and any share keeps its state.
    Close,
    /// The share that `Stop sharing` ended, by qualified id.
    Stopped(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Copied {
    Code,
    Link,
}

pub struct ShareDialog {
    backend: Arc<dyn Backend>,
    session: String,
    agent: String,
    machine: String,
    /// What the header says the conversation is: its session and agent.
    subtitle: SharedString,
    step: Step,
    /// How many guests the link lets in: one unless the host picks more, and never more than the share has places for.
    uses: Entity<Select>,
    /// What the guests who use the link may do.
    role: Entity<Select>,
    /// When the link stops working.
    expires: Entity<Select>,
    ends: Entity<Select>,
    history: bool,
    /// The Drive project of the session, whose documents guests may see. None for a session without a repo.
    project: Option<String>,
    documents: bool,
    /// Whether guests see the tasks of the session.
    tasks: bool,
    /// Whether guests see the diff of the session.
    diff: bool,
    /// The session works in a repository, so it has a diff to show. A chat has none.
    has_repo: bool,
    /// A call is on its way: the primary says so and takes no click.
    working: Option<&'static str>,
    failure: Option<Failure>,
    now: Instant,
    /// Stop sharing was picked and waits for its answer.
    confirming_stop: bool,
    copied: Option<Copied>,
    /// Each copy counts, so only the last one's timer takes "Copied" away.
    copies: u64,
    focus: FocusHandle,
    _clock: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ShareDialogEvent> for ShareDialog {}

/// The machine a session id names: `box/s-1a2b` is box's, a bare id is this computer's.
pub fn machine_of_session(session: &str) -> &str {
    session.split_once('/').map_or("local", |(machine, _)| machine)
}

/// The Drive project the daemon shares for this session: its repo's, and none for a chat or an agent workspace.
fn project_of(session: &Value) -> Option<String> {
    let repo = session["repo"].as_str().filter(|repo| repo.split('/').filter(|part| !part.is_empty()).count() == 2)?;
    session["workspace"].is_null().then(|| repo.to_owned())
}

impl ShareDialog {
    pub fn new(backend: Arc<dyn Backend>, session: String, agent: String, subtitle: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let machine = machine_of_session(&session).to_owned();
        let weak = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let handled = weak.update(cx, |this, cx| this.key(&event.keystroke, window, cx)).unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
        let uses = pick_list("share-uses", guest_counts(MAX_GUESTS), 0, window, cx);
        let roles: Vec<SelectItem> = Role::PICKABLE.into_iter().map(|role| SelectItem::new(role.word(), role.label()).detail(role.detail())).collect();
        let role_at = Role::PICKABLE.into_iter().position(|role| role == Role::default()).unwrap_or(0);
        let role = pick_list("share-role", roles, role_at, window, cx);
        let expires_at = LinkExpires::ALL.into_iter().position(|expires| expires == LinkExpires::default()).unwrap_or(0);
        let expires = pick_list("share-expires", LinkExpires::ALL.into_iter().map(|expires| SelectItem::new(expires.wire(), expires.label())).collect(), expires_at, window, cx);
        let ends_at = Ends::ALL.into_iter().position(|ends| ends == Ends::default()).unwrap_or(0);
        let ends = pick_list("share-ends", Ends::ALL.into_iter().map(|ends| SelectItem::new(ends.wire(), ends.label())).collect(), ends_at, window, cx);
        // The pick leaves the keyboard on the dialog, so the next Enter makes the link and does not open the list again.
        let mut subscriptions = vec![keys];
        for select in [&uses, &role, &expires, &ends] {
            subscriptions.push(cx.observe(select, |_, _, cx| cx.notify()));
            subscriptions.push(cx.subscribe_in(select, window, |this, _, SelectEvent::Change(_), window, cx| {
                this.focus.focus(window, cx);
                cx.notify();
            }));
        }
        let project = crate::daemon::with_sessions(|sessions| sessions.items.get(&session).and_then(project_of));
        let has_repo = crate::daemon::with_sessions(|sessions| sessions.items.get(&session).is_none_or(|item| item["kind"] != "chat"));
        let mut dialog = ShareDialog {
            backend,
            session,
            agent,
            machine,
            subtitle: subtitle.into(),
            step: Step::Checking,
            uses,
            role,
            expires,
            ends,
            history: true,
            project,
            has_repo,
            documents: true,
            tasks: true,
            diff: true,
            working: None,
            failure: None,
            now: Instant::now(),
            confirming_stop: false,
            copied: None,
            copies: 0,
            focus: cx.focus_handle(),
            _clock: None,
            _subscriptions: subscriptions,
        };
        dialog.check_settings(cx);
        dialog
    }

    /// The step after the opt-in. A share that waits on a link or a code or on the host's answer to a guest, or has no place left, shows as
    /// it stands.
    fn begin(&mut self, cx: &mut Context<Self>) {
        match self.backend.shared(&self.session, &self.agent) {
            None => self.step = Step::Form,
            Some(share) if !wants_invite(&share) || is_full(&share) || share.guests.iter().any(|guest| guest.state == GuestState::Requesting) => {
                self.now = Instant::now();
                self.step = Step::Made(Box::new(share));
                self.start_clock(cx);
            }
            Some(share) => self.ask_for_invite(share, cx),
        }
    }

    /// The form for another link of `share`: one guest again, the last link's role, and only the counts the share has places for.
    fn ask_for_invite(&mut self, share: Share, cx: &mut Context<Self>) {
        let counts = guest_counts(MAX_GUESTS.saturating_sub(share.holding_a_place()));
        self.uses.update(cx, |select, cx| {
            select.set_selected(counts.first().cloned(), cx);
            select.set_items(counts, cx);
        });
        if let Some(invite) = &share.invite {
            self.role.update(cx, |select, cx| {
                if Role::PICKABLE.contains(&invite.role) {
                    select.set_selected(Some(SelectItem::new(invite.role.word(), invite.role.label())), cx);
                }
            });
        }
        self.failure = None;
        self.step = Step::Invite(Box::new(share));
        cx.notify();
    }

    /// After a failed call: someone else can share the conversation or end its share while the form is open, and then the same call fails on
    /// every try. The dialog goes to the step the conversation is at now.
    fn follow_share(&mut self, cx: &mut Context<Self>) {
        let asked = match &self.step {
            Step::Invite(share) => Some(share.qualified_id()),
            _ => None,
        };
        if self.backend.shared(&self.session, &self.agent).map(|share| share.qualified_id()) != asked {
            self.begin(cx);
        }
    }

    fn in_form(&self) -> bool {
        matches!(self.step, Step::Form | Step::Invite(_))
    }

    #[cfg(test)]
    pub fn step(&self) -> &Step {
        &self.step
    }

    fn check_settings(&mut self, cx: &mut Context<Self>) {
        let (backend, machine) = (self.backend.clone(), self.machine.clone());
        cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { backend.settings(&machine) }).await;
            let _ = this.update(cx, |this, cx| {
                match answer {
                    Ok(Settings { enabled: true, .. }) => this.begin(cx),
                    Ok(Settings { relay, .. }) => this.step = Step::OptIn { relay },
                    Err(failure) => {
                        this.begin(cx);
                        this.failure = Some(failure);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The dialog's keys; true when it took one. Esc and Enter belong to the dialog while it is open, as in every dialog.
    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (key, modifiers) = (keystroke.key.as_str(), &keystroke.modifiers);
        let choosing = self.in_form() && self.working.is_none();
        if choosing && [&self.uses, &self.role, &self.expires, &self.ends].map(Entity::clone).iter().any(|select| select.update(cx, |select, cx| select.handle_key(keystroke, window, cx))) {
            return true;
        }
        match ui::dialog::key_answer(key, modifiers, false) {
            Some(ui::dialog::Answer::Cancel) => {
                self.dismiss(cx);
                true
            }
            Some(ui::dialog::Answer::Confirm) => {
                self.primary(cx);
                true
            }
            None => false,
        }
    }

    /// Esc, the scrim, the X and Cancel. They do nothing while a call is on its way: the dialog would close on a share it is still making
    /// or ending, and the person would not see how that ended. On the stop question they go back to the link.
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.working.is_some() {
            return;
        }
        if self.confirming_stop {
            self.confirming_stop = false;
            cx.notify();
            return;
        }
        cx.emit(ShareDialogEvent::Close);
    }

    /// What Enter and the primary button do at this step.
    fn primary(&mut self, cx: &mut Context<Self>) {
        if self.working.is_some() {
            return;
        }
        match self.step {
            Step::Checking => {}
            Step::OptIn { .. } => self.turn_on(cx),
            Step::Form | Step::Invite(_) => self.create(cx),
            Step::Made(_) if self.confirming_stop => self.stop(cx),
            Step::Made(_) => cx.emit(ShareDialogEvent::Close),
        }
    }

    fn turn_on(&mut self, cx: &mut Context<Self>) {
        self.working = Some("Turning on...");
        self.failure = None;
        let (backend, machine) = (self.backend.clone(), self.machine.clone());
        cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { backend.turn_on(&machine) }).await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                match answer {
                    Ok(()) => this.begin(cx),
                    Err(failure) => this.failure = Some(failure),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Create invite link: `share.create` with a link, or `share.invite` for a conversation that is shared already.
    pub(crate) fn create(&mut self, cx: &mut Context<Self>) {
        let shared = match &self.step {
            Step::Form => None,
            Step::Invite(share) => Some(share.qualified_id()),
            _ => return,
        };
        if self.working.is_some() {
            return;
        }
        self.working = Some("Creating...");
        self.failure = None;
        let (role, link) = (self.picked_role(cx), self.picked_link(cx));
        let mut input = json!({ "session": self.session, "agent": self.agent, "ends": self.picked_ends(cx).wire(), "history": self.history, "tasks": self.tasks, "diff": self.diff && self.has_repo, "link": link.json() });
        if role != Role::Participant {
            input["role"] = json!(role.word());
        }
        if self.project.is_some() {
            input["documents"] = json!(self.documents);
        }
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let answer = cx
                .background_executor()
                .spawn(async move {
                    match shared {
                        Some(share) => backend.invite(&share, role, link),
                        None => backend.create(input),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                match answer {
                    Ok(share) => {
                        this.now = Instant::now();
                        this.step = Step::Made(Box::new(share));
                        this.start_clock(cx);
                    }
                    Err(failure) => {
                        this.follow_share(cx);
                        this.failure = Some(failure);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The role the host picked for the guests of the link.
    fn picked_role(&self, cx: &App) -> Role {
        self.role.read(cx).selected().and_then(|item| Role::from_word(&item.value)).unwrap_or_default()
    }

    fn picked_link(&self, cx: &App) -> LinkAsk {
        let uses = self.uses.read(cx).selected().and_then(|item| item.value.parse::<u8>().ok()).unwrap_or(1);
        let expires = self.expires.read(cx).selected().and_then(|item| LinkExpires::from_wire(&item.value)).unwrap_or_default();
        LinkAsk { uses, expires }
    }

    fn picked_ends(&self, cx: &App) -> Ends {
        self.ends.read(cx).selected().and_then(|item| Ends::from_wire(&item.value)).unwrap_or_default()
    }

    fn ask_to_stop(&mut self, cx: &mut Context<Self>) {
        if self.working.is_none() && matches!(self.step, Step::Made(_)) {
            self.confirming_stop = true;
            cx.notify();
        }
    }

    /// `share.allow` or `share.deny` for a guest who asks. The guest's new state comes back as `share.changed`.
    fn answer(&mut self, guest: u8, allow: bool, cx: &mut Context<Self>) {
        let Step::Made(share) = &self.step else { return };
        if self.working.is_some() {
            return;
        }
        self.working = Some("Answering...");
        self.failure = None;
        let (backend, id) = (self.backend.clone(), share.qualified_id());
        cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { backend.answer(&id, guest, allow) }).await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                if let Err(failure) = answer {
                    this.failure = Some(failure);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// `share.uninvite`: the link lets nobody in. Guests who are in stay. The new state comes back as `share.changed`.
    fn turn_off_invite(&mut self, cx: &mut Context<Self>) {
        let Step::Made(share) = &self.step else { return };
        if self.working.is_some() {
            return;
        }
        self.working = Some("Turning off...");
        self.failure = None;
        let (backend, id) = (self.backend.clone(), share.qualified_id());
        cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { backend.uninvite(&id) }).await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                if let Err(failure) = answer {
                    this.failure = Some(failure);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Copy link on an invite: the link comes from `share.link` on the background executor, and goes to the clipboard when it arrives.
    fn copy_invite_link(&mut self, cx: &mut Context<Self>) {
        let Step::Made(share) = &self.step else { return };
        if self.working.is_some() {
            return;
        }
        self.failure = None;
        let (backend, id) = (self.backend.clone(), share.qualified_id());
        cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { backend.link(&id) }).await;
            let _ = this.update(cx, |this, cx| match answer {
                Ok(link) => this.copy(Copied::Link, link, cx),
                Err(failure) => {
                    this.failure = Some(failure);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let Step::Made(share) = &self.step else { return };
        if self.working.is_some() {
            return;
        }
        self.confirming_stop = false;
        self.working = Some("Stopping...");
        self.failure = None;
        let (backend, id) = (self.backend.clone(), share.qualified_id());
        cx.spawn(async move |this, cx| {
            let stopped = id.clone();
            let answer = cx.background_executor().spawn(async move { backend.stop(&stopped) }).await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                match answer {
                    Ok(()) => cx.emit(ShareDialogEvent::Stopped(id)),
                    Err(failure) => this.failure = Some(failure),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The countdown is data: the clock only moves the number, once a second, and draws nothing itself. Under test the clock is set by hand.
    fn start_clock(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        self._clock = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |this, cx| this.tick(Instant::now(), cx)).is_err() {
                    break;
                }
            }
        }));
    }

    pub(crate) fn tick(&mut self, now: Instant, cx: &mut Context<Self>) {
        self.now = now;
        cx.notify();
    }

    fn copy(&mut self, what: Copied, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(what);
        self.copies += 1;
        let copy = self.copies;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::ui::copy_button::SHOWN).await;
            let _ = this.update(cx, |this, cx| {
                if this.copies == copy {
                    this.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The share as it stands now: the daemon's later word over what `share.create` answered.
    fn shown_share(&self, made: &Share) -> Share {
        self.backend.current(&made.qualified_id()).unwrap_or_else(|| made.clone())
    }

    fn primary_label(&self) -> SharedString {
        if let Some(words) = self.working {
            return words.into();
        }
        match &self.step {
            Step::Checking | Step::Form | Step::Invite(_) => "Create invite link".into(),
            Step::OptIn { .. } => "Turn on sharing".into(),
            Step::Made(_) => "Done".into(),
        }
    }

    #[cfg(test)]
    pub(crate) fn copied(&self) -> bool {
        self.copied.is_some()
    }

    #[cfg(test)]
    pub(crate) fn confirming_stop(&self) -> bool {
        self.confirming_stop
    }

    #[cfg(test)]
    pub(crate) fn set_working(&mut self, words: Option<&'static str>) {
        self.working = words;
    }

    #[cfg(test)]
    pub(crate) fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }
}

/// `m:ss` for the time a code has left, or none once it has run out.
pub fn countdown(left: Duration) -> Option<String> {
    if left.is_zero() {
        return None;
    }
    let seconds = left.as_millis().div_ceil(1000) as u64;
    Some(format!("{}:{:02}", seconds / 60, seconds % 60))
}

/// The host name of a relay address, as the opt-in text names it.
fn relay_name(relay: &str) -> &str {
    let rest = relay.split_once("://").map_or(relay, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or(rest)
}

/// Where the opt-in says it is: "this computer" for the machine the app runs on, else the machine's name.
fn place_words(machine: &str) -> String {
    if machine == "local" { "this computer".to_owned() } else { machine.to_owned() }
}

fn opt_in_words(machine: &str, relay: &str) -> String {
    let relay = Some(relay_name(relay)).filter(|name| !name.is_empty()).unwrap_or("a relay");
    format!(
        "Sharing is off on {place}. Turning it on lets ktrlr accept a connection from each guest you allow, only while a share is waiting or live. Nothing listens the rest of the time. Traffic is encrypted end to end. When a direct connection fails it goes through {relay}, which can't read it. You can turn sharing off again in Settings, Sharing.",
        place = place_words(machine),
    )
}

/// What the line under the code says now.
fn code_line(share: &Share, now: Instant) -> String {
    if share.is_over() {
        return "This share ended.".to_owned();
    }
    match (&share.code, share.code_left(now)) {
        (Some(_), Some(left)) => match countdown(left) {
            Some(left) => format!("Works once. Expires in {left} if nobody joins."),
            None => "The code expired.".to_owned(),
        },
        (Some(_), None) => "Works once.".to_owned(),
        (None, _) => match share.code_off {
            Some(CodeOff::WrongCode) => WRONG_CODE.to_owned(),
            Some(CodeOff::Expired) => "Nobody used the code in time, so it is off. Make a new invite for a guest.".to_owned(),
            Some(CodeOff::Failed | CodeOff::Unknown) => "The code stopped working before anyone got in. Make a new invite and send it.".to_owned(),
            None => "A guest used the code.".to_owned(),
        },
    }
}

/// A share whose invite link is what the dialog shows: it has one and no code is out.
fn is_linked(share: &Share) -> bool {
    share.code.is_none() && share.invite.is_some()
}

/// Whether nobody can join the share now: no code is out, and its link is off or someone else holds the link's room.
fn wants_invite(share: &Share) -> bool {
    share.code.is_none() && share.invite.as_ref().is_none_or(|invite| !invite.is_live() || invite.taken)
}

fn is_full(share: &Share) -> bool {
    share.holding_a_place() >= MAX_GUESTS
}

/// The guest counts a link can take while the share has `places` left. The daemon takes one to four.
fn guest_counts(places: usize) -> Vec<SelectItem> {
    (1..=places.clamp(1, MAX_GUESTS)).map(|n| SelectItem::new(n.to_string(), n.to_string())).collect()
}

/// One of the form's lists, on its default item.
fn pick_list(id: &'static str, items: Vec<SelectItem>, at: usize, window: &mut Window, cx: &mut Context<ShareDialog>) -> Entity<Select> {
    cx.new(|cx| {
        let mut select = Select::new(id, window, cx);
        select.set_compact(true);
        select.fit_list(z(PICK_LIST));
        select.set_selected(items.get(at).cloned(), cx);
        select.set_items(items, cx);
        select
    })
}

/// The width of the form's lists: the longest choice with the chevron.
const PICK_WIDTH: f32 = 136.0;
/// The width a list opens to: the roles say what each lets a guest do.
const PICK_LIST: f32 = 360.0;
/// The line height of the words under the link. They keep the room of two lines, so nothing moves when they say why the link is off.
const INVITE_LINE: f32 = tokens::text::BODY * 1.4;
/// The slot of Copy, so "Copied" does not move the link beside it.
const COPY_WIDTH: f32 = 92.0;

/// "58:12" under an hour, "1 h 5 min" from an hour on: a four hour link never reads "240:00".
pub(crate) fn invite_left_words(left: Duration) -> String {
    let minutes = left.as_secs().div_ceil(60);
    if minutes <= 60 {
        return countdown(left).unwrap_or_default();
    }
    match (minutes / 60, minutes % 60) {
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// What the line under the invite link says now: how it stands while it works, and why it is off when it is not.
fn invite_line(share: &Share, invite: &Invite, now: Instant) -> String {
    if share.is_over() {
        return "This share ended.".to_owned();
    }
    if invite.taken && invite.off.is_none() {
        return TAKEN_LINE.to_owned();
    }
    match invite.off {
        None => {
            let used = format!("{} of {} used", invite.used, invite.uses);
            match (invite.deadline, invite.left(now).filter(|left| !left.is_zero())) {
                (None, _) => format!("{}. {used}. Lasts as long as the share.", invite.role.label()),
                (Some(_), Some(left)) => format!("{}. {used}. Expires in {}.", invite.role.label(), invite_left_words(left)),
                (Some(_), None) => "The invite expired.".to_owned(),
            }
        }
        Some(InviteOff::Expired) => "The invite expired. Make a new invite for more guests.".to_owned(),
        Some(InviteOff::UsedUp) if invite.uses == 1 => "The invite let in its guest. Make a new one for more.".to_owned(),
        Some(InviteOff::UsedUp) => format!("The invite let in all {} guests. Make a new one for more.", invite.uses),
        Some(InviteOff::Off) => "You turned the invite off. Guests who are in stay.".to_owned(),
        Some(InviteOff::Denials) => format!("{} guests were denied or failed to join. Make a new invite.", invite.denials),
        Some(InviteOff::Unknown) => "The invite is off. Make a new one if you need it.".to_owned(),
    }
}

/// What the invite line adds when someone else holds the link's room.
const TAKEN_LINE: &str = "Someone else holds this link's room on the code server, so nobody can join with it. Make a new invite.";

/// What the dialog says when a wrong guess turned the code off (the design's E3).
const WRONG_CODE: &str = "Someone tried this code with the wrong words, so it is off. Nobody got in. Make a new invite and send it.";

const LINK_INTRO: &str = "Anyone with the link can ask to join. You allow each guest.";

/// What the dialog says about the guests.
fn waiting_line(share: &Share) -> String {
    if share.is_over() {
        return String::new();
    }
    if let Some(asking) = share.guests.iter().find(|g| g.state == GuestState::Requesting) {
        return format!("{} is waiting for your answer.", asking.shown_name());
    }
    let names: Vec<String> = share.allowed().map(Guest::shown_name).collect();
    if !names.is_empty() {
        return format!("Shared with {}.", names.join(", "));
    }
    if share.state == ShareState::Pending && share.code.is_none() && share.code_off.is_none() && share.invite.is_none() {
        return "Waiting for the guest to finish joining.".to_owned();
    }
    if is_linked(share) && !wants_invite(share) { LINK_INTRO.to_owned() } else { "Waiting for a guest. You allow each guest before they get in.".to_owned() }
}

impl Render for ShareDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        let weak = cx.entity().downgrade();
        let dismiss = move |_: &mut Window, cx: &mut App| {
            weak.update(cx, |this, cx| this.dismiss(cx)).ok();
        };
        let band = self.failure.as_ref().map(|f| error_band(f.message.clone(), Some(f.hint.clone().into())));
        let busy = self.working.is_some();
        if self.confirming_stop && matches!(self.step, Step::Made(_)) {
            return div().id("share-dialog").absolute().inset_0().track_focus(&self.focus).child(
                Dialog::new("share-stop-panel", "Stop sharing?", Icon::Ban)
                    .subtitle(self.subtitle.clone())
                    .child(note("This ends the share now. Guests who are in lose access, and nobody can join any more."))
                    .error(band)
                    .actions(
                        Button::new("share-stop-cancel", "Cancel", ButtonKind::Secondary).disabled(busy).on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
                        Button::new("share-stop-confirm", "Stop sharing", ButtonKind::Primary).kbd("\u{21b5}").disabled(busy).on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                    )
                    .narrow()
                    .danger(true)
                    .on_dismiss(dismiss),
            );
        }
        let shown = match &self.step {
            Step::Made(made) => Some(self.shown_share(made)),
            _ => None,
        };
        let body: Vec<AnyElement> = match (&self.step, &shown) {
            (Step::Checking, _) => vec![note("Checking whether sharing is on...")],
            (Step::OptIn { relay }, _) => vec![note(opt_in_words(&self.machine, relay))],
            (Step::Form | Step::Invite(_), _) => self.form(cx),
            (Step::Made(_), Some(share)) => self.made_body(share, cx),
            _ => Vec::new(),
        };
        let primary = Button::new("share-primary", self.primary_label(), ButtonKind::Primary)
            .kbd("\u{21b5}")
            .disabled(busy || matches!(self.step, Step::Checking))
            .on_click(cx.listener(|this, _, _, cx| this.primary(cx)));
        let dialog = body.into_iter().fold(Dialog::new("share-dialog-panel", "Share conversation", Icon::Share).subtitle(self.subtitle.clone()), Dialog::child).error(band);
        let dialog = if matches!(self.step, Step::Made(_)) {
            dialog.only_action(primary)
        } else {
            dialog.actions(Button::new("share-cancel", "Cancel", ButtonKind::Secondary).disabled(busy).on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))), primary)
        };
        div().id("share-dialog").absolute().inset_0().track_focus(&self.focus).child(dialog.on_dismiss(dismiss))
    }
}

fn note(words: impl Into<SharedString>) -> AnyElement {
    div().text_size(z(tokens::text::FIELD)).line_height(z(tokens::text::FIELD * 1.45)).text_color(c("muted")).child(words.into()).into_any_element()
}

impl ShareDialog {
    fn form(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let pick = |select: &Entity<Select>| div().w(z(PICK_WIDTH)).child(select.clone());
        let mut rows = vec![
            ui::setting::row("Guests", None, pick(&self.uses)).into_any_element(),
            ui::setting::row("Role", Some(div().min_h(z(2.0 * ui::setting::ABOUT_LINE)).child(self.picked_role(cx).detail()).into_any_element()), pick(&self.role)).into_any_element(),
            ui::setting::row("Link works for", None, pick(&self.expires)).into_any_element(),
        ];
        if matches!(self.step, Step::Form) {
            let history = self.history;
            let this = cx.entity().downgrade();
            rows.push(ui::setting::row("Share ends", None, pick(&self.ends)).into_any_element());
            rows.push(
                ui::setting::row(
                    "Show earlier messages",
                    Some(div().child(if history { "On: guests see the whole conversation, tool output included." } else { "Off: guests see only what is said after they join." }).into_any_element()),
                    div().flex().flex_none().debug_selector(|| "share-history".into()).child(ui::Switch::new("share-history", history).label("Show earlier messages").on_change(move |next, _, cx| {
                        this.update(cx, |this, cx| {
                            this.history = next;
                            cx.notify();
                        })
                        .ok();
                    })),
                )
                .into_any_element(),
            );
            rows.push(self.also_see_row(cx));
        }
        vec![ui::setting::card(rows).into_any_element(), note(LINK_INTRO)]
    }

    fn also_see_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let switch = |id: &'static str, name: &'static str, on: bool, set: fn(&mut Self, bool)| {
            let this = cx.entity().downgrade();
            let switch = ui::Switch::new(id, on).label(name).on_change(move |next, _, cx| {
                this.update(cx, |this, cx| {
                    set(this, next);
                    cx.notify();
                })
                .ok();
            });
            people::part_switch(name, format!("{id}-switch"), switch)
        };
        let documents = self.project.is_some().then(|| switch("share-documents", "Documents", self.documents, |this, on| this.documents = on).into_any_element());
        let tasks = people::with_tasks_tip("share-tasks-row", switch("share-tasks", "Tasks", self.tasks, |this, on| this.tasks = on)).into_any_element();
        let diff = self.has_repo.then(|| switch("share-diff", "Diff", self.diff, |this, on| this.diff = on).into_any_element());
        let about = people::also_see_words(self.project.as_deref().map(|project| (Some(project), self.documents)), self.tasks, self.has_repo.then_some(self.diff), None, None);
        // Room for three lines, so the card keeps its height when the words change.
        let about = div().min_h(z(3.0 * ui::setting::ABOUT_LINE)).child(about).into_any_element();
        ui::setting::row("Guests also see", Some(about), people::part_switches(documents.into_iter().chain([tasks]).chain(diff))).into_any_element()
    }

    /// The invite link: cut short with Copy beside it, how it stands with Turn off beside that, and who asks. The link never shows
    /// whole, so a screen share does not hand it out; Copy does.
    fn invite_body(&self, share: &Share, invite: &Invite, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let live = invite.is_live() && !share.is_over();
        let slot = div()
            .id("share-invite-link")
            .debug_selector(|| "share-invite-link".into())
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .h(z(tokens::size::MENU_ROW))
            .px(z(space::ROW))
            .rounded(z(tokens::radius::CONTROL_SM))
            .border_1()
            .border_color(c("border"))
            .bg(c("canvas"))
            .font_family(ui::mono())
            .text_size(z(tokens::text::FIELD))
            .text_color(if live { c("foreground") } else { c("dim") })
            .child(div().min_w_0().truncate().child(INVITE_SHOWN));
        let busy = self.working.is_some();
        let copy = div().flex().flex_none().justify_end().w(z(COPY_WIDTH)).child(
            Button::new("share-copy-invite", if self.copied == Some(Copied::Link) { "Copied" } else { "Copy" }, ButtonKind::Secondary)
                .compact()
                .with_icon(Icon::Copy)
                .disabled(!live)
                .on_click(cx.listener(|this, _, _, cx| this.copy_invite_link(cx))),
        );
        let turn_off =
            Button::new("share-turn-off-invite", "Turn off", ButtonKind::Secondary).compact().danger_ink().disabled(!live || busy).on_click(cx.listener(|this, _, _, cx| this.turn_off_invite(cx)));
        let line = div()
            .id("share-invite-line")
            .debug_selector(|| "share-invite-line".into())
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .min_h(z(2.0 * INVITE_LINE))
            .text_size(z(tokens::text::BODY))
            .line_height(z(INVITE_LINE))
            .text_color(c("muted"))
            .child(div().min_w_0().child(invite_line(share, invite, self.now)));
        let mut body = vec![
            div().flex().items_center().gap(z(space::ROW)).child(slot).child(copy).into_any_element(),
            div().flex().items_center().gap(z(space::ROW)).child(line).child(turn_off).into_any_element(),
            div().id("share-waiting").debug_selector(|| "share-waiting".into()).text_size(z(tokens::text::BODY)).text_color(c("muted")).child(waiting_line(share)).into_any_element(),
        ];
        body.extend(share.guests.iter().filter(|g| g.state == GuestState::Requesting).map(|guest| self.asking_row(guest, cx)));
        body.extend(self.share_footer(share, cx));
        body
    }

    fn made_body(&self, share: &Share, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if let Some(invite) = share.invite.as_ref().filter(|_| is_linked(share)) {
            return self.invite_body(share, invite, cx);
        }
        let code = share.code.clone().unwrap_or_default();
        let link = share.link.clone().unwrap_or_default();
        let live_code = share.code.is_some() && !share.is_over();
        let big = div()
            .id("share-code")
            .debug_selector(|| "share-code".into())
            .flex()
            .items_center()
            .justify_center()
            .min_h(z(tokens::size::LIST_ROW_TALL))
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(c("border"))
            .bg(c("canvas"))
            .font_family(ui::mono())
            .text_size(z(tokens::text::HEADING))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if live_code { c("foreground") } else { c("dim") })
            .child(if code.is_empty() { "-".to_owned() } else { code.clone() });
        let (copy_code, copy_link) = (code.clone(), link.clone());
        let buttons = div()
            .flex()
            .gap(z(space::ROW))
            .child(
                Button::new("share-copy-code", if self.copied == Some(Copied::Code) { "Copied" } else { "Copy code" }, ButtonKind::Secondary)
                    .with_icon(Icon::Copy)
                    .disabled(!live_code)
                    .on_click(cx.listener(move |this, _, _, cx| this.copy(Copied::Code, copy_code.clone(), cx))),
            )
            .child(
                Button::new("share-copy-link", if self.copied == Some(Copied::Link) { "Copied" } else { "Copy link" }, ButtonKind::Secondary)
                    .with_icon(Icon::Copy)
                    .disabled(!live_code || link.is_empty())
                    .on_click(cx.listener(move |this, _, _, cx| this.copy(Copied::Link, copy_link.clone(), cx))),
            );
        let mut body = vec![
            big.into_any_element(),
            div().id("share-code-line").debug_selector(|| "share-code-line".into()).text_size(z(tokens::text::BODY)).text_color(c("muted")).child(code_line(share, self.now)).into_any_element(),
            buttons.into_any_element(),
            div().id("share-link").text_size(z(tokens::text::DETAIL)).font_family(ui::mono()).text_color(c("dim")).truncate().child(link).into_any_element(),
            div().id("share-waiting").debug_selector(|| "share-waiting".into()).text_size(z(tokens::text::BODY)).text_color(c("muted")).child(waiting_line(share)).into_any_element(),
        ];
        body.extend(share.guests.iter().filter(|g| g.state == GuestState::Requesting).map(|guest| self.asking_row(guest, cx)));
        body.extend(self.share_footer(share, cx));
        body
    }

    /// Stop sharing, and New invite while nobody can join: the row under the guests.
    fn share_footer(&self, share: &Share, cx: &mut Context<Self>) -> Option<AnyElement> {
        if share.is_over() {
            return None;
        }
        let busy = self.working.is_some();
        let full = is_full(share);
        let new_invite = wants_invite(share).then(|| {
            let share = share.clone();
            let button =
                Button::new("share-new-invite", "New invite", ButtonKind::Primary).compact().disabled(busy || full).on_click(cx.listener(move |this, _, _, cx| this.ask_for_invite(share.clone(), cx)));
            if full { button.tip("Four guests is the most at once") } else { button }
        });
        Some(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(Button::new("share-stop", "Stop sharing", ButtonKind::Secondary).compact().danger_ink().disabled(busy).on_click(cx.listener(|this, _, _, cx| this.ask_to_stop(cx))))
                .children(new_invite)
                .into_any_element(),
        )
    }

    /// A guest who asks, with the two answers: the toast's Allow and Deny, for a host who closed the toast.
    fn asking_row(&self, guest: &Guest, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.working.is_some();
        let id = guest.id;
        let who = div().flex().flex_col().flex_1().min_w_0().child(div().truncate().text_size(z(tokens::text::BODY)).text_color(c("foreground")).child(guest.shown_name())).child(
            div()
                .id(("share-asking-words", usize::from(id)))
                .debug_selector(move || format!("share-asking-words-{id}"))
                .truncate()
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("dim"))
                .child(guest.request_line()),
        );
        div()
            .id(("share-asking", usize::from(id)))
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .child(who)
            .child(
                Button::new(SharedString::from(format!("share-deny-{id}")), "Deny", ButtonKind::Secondary)
                    .compact()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| this.answer(id, false, cx))),
            )
            .child(
                Button::new(SharedString::from(format!("share-allow-{id}")), "Allow", ButtonKind::Primary)
                    .compact()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| this.answer(id, true, cx))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{
        Backend, CodeOff, Invite, InviteOff, LINK_INTRO, LinkAsk, LinkExpires, Role, Settings, Share, ShareDialog, ShareDialogEvent, Step, WRONG_CODE, code_line, countdown, invite_left_words,
        invite_line, opt_in_words, relay_name, waiting_line,
    };
    use crate::new_session::Failure;
    use crate::sharing::state::INVITE_SHOWN;
    use gpui::{AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    fn share(state: &str, guests: Value) -> Share {
        serde_json::from_value::<Share>(json!({
            "id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": state, "code": "4821-7730", "link": "https://cloud.ktrlr.app/j/4821-7730",
            "code_expires_in_ms": 90_000u64, "history": true, "created_at": 1, "guests": guests,
        }))
        .unwrap()
        .anchored(Instant::now())
    }

    /// When the share's code had its full ninety seconds left.
    fn issued(share: &Share) -> Instant {
        share.code_deadline.expect("the code expires") - Duration::from_secs(90)
    }

    fn failure(message: &str) -> Failure {
        Failure { message: message.into(), hint: String::new(), op_id: None }
    }

    fn mia_asks() -> Value {
        json!([{ "id": 1, "name": "Mia", "state": "requesting", "words": ["amber", "tiger"] }])
    }

    struct Fake {
        /// Every call, as `op machine-or-id`.
        calls: Arc<Mutex<Vec<String>>>,
        created: Arc<Mutex<Vec<Value>>>,
        enabled: Arc<Mutex<bool>>,
        /// What `create` and `invite` fail with.
        fail_create: Arc<Mutex<Option<Failure>>>,
        /// What the app knows of the share after `create` answered.
        known: Arc<Mutex<Option<Share>>>,
        /// The share the conversation has when the dialog opens.
        shared: Arc<Mutex<Option<Share>>>,
        /// What `invite` answers.
        invited: Arc<Mutex<Option<Share>>>,
        /// What `create` answers when it is set.
        made: Arc<Mutex<Option<Share>>>,
        relay: &'static str,
    }

    impl Fake {
        fn new(enabled: bool) -> Fake {
            Fake {
                calls: Default::default(),
                created: Default::default(),
                enabled: Arc::new(Mutex::new(enabled)),
                fail_create: Default::default(),
                known: Default::default(),
                shared: Default::default(),
                invited: Default::default(),
                made: Default::default(),
                relay: "https://relay.ktrlr.app",
            }
        }
    }

    impl Backend for Fake {
        fn settings(&self, machine: &str) -> Result<Settings, Failure> {
            self.calls.lock().unwrap().push(format!("settings {machine}"));
            Ok(Settings { enabled: *self.enabled.lock().unwrap(), relay: self.relay.into() })
        }
        fn turn_on(&self, machine: &str) -> Result<(), Failure> {
            self.calls.lock().unwrap().push(format!("turn_on {machine}"));
            *self.enabled.lock().unwrap() = true;
            Ok(())
        }
        fn create(&self, input: Value) -> Result<Share, Failure> {
            self.calls.lock().unwrap().push("create".into());
            self.created.lock().unwrap().push(input);
            let made = self.made.lock().unwrap().clone().unwrap_or_else(|| share("pending", json!([])));
            self.fail_create.lock().unwrap().clone().map_or(Ok(made), Err)
        }
        fn stop(&self, share: &str) -> Result<(), Failure> {
            self.calls.lock().unwrap().push(format!("stop {share}"));
            Ok(())
        }
        fn answer(&self, share: &str, guest: u8, allow: bool) -> Result<(), Failure> {
            self.calls.lock().unwrap().push(format!("{} {share} {guest}", if allow { "allow" } else { "deny" }));
            Ok(())
        }
        fn invite(&self, id: &str, role: Role, link: LinkAsk) -> Result<Share, Failure> {
            self.calls.lock().unwrap().push(format!("invite {id} {} {} {}", role.word(), link.uses, link.expires.wire()));
            let invited = self.invited.lock().unwrap().clone().unwrap_or_else(|| share("pending", json!([])));
            self.fail_create.lock().unwrap().clone().map_or(Ok(invited), Err)
        }
        fn uninvite(&self, id: &str) -> Result<(), Failure> {
            self.calls.lock().unwrap().push(format!("uninvite {id}"));
            Ok(())
        }
        fn link(&self, share: &str) -> Result<String, Failure> {
            self.calls.lock().unwrap().push(format!("link {share}"));
            Ok(LINK.to_owned())
        }
        fn current(&self, _: &str) -> Option<Share> {
            self.known.lock().unwrap().clone()
        }
        fn shared(&self, _: &str, _: &str) -> Option<Share> {
            self.shared.lock().unwrap().clone()
        }
    }

    struct Host {
        dialog: Entity<ShareDialog>,
        events: Vec<ShareDialogEvent>,
        _events: Subscription,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.dialog.clone())
        }
    }

    fn open<'a>(cx: &'a mut TestAppContext, backend: Fake, session: &str) -> (Entity<Host>, &'a mut VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let session = session.to_owned();
        let (host, cx) = cx.add_window_view(|window, cx| {
            let dialog = cx.new(|cx| ShareDialog::new(Arc::new(backend), session, "claude".into(), "fix-login / claude".into(), window, cx));
            let events = cx.subscribe(&dialog, |this: &mut Host, _, event: &ShareDialogEvent, _| this.events.push(event.clone()));
            Host { dialog, events: Vec::new(), _events: events }
        });
        cx.run_until_parked();
        (host, cx)
    }

    fn step(host: &Entity<Host>, cx: &mut VisualTestContext) -> Step {
        cx.read(|cx| host.read(cx).dialog.read(cx).step().clone())
    }

    fn events(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<ShareDialogEvent> {
        cx.read(|cx| host.read(cx).events.clone())
    }

    fn dialog(host: &Entity<Host>, cx: &mut VisualTestContext) -> Entity<ShareDialog> {
        cx.read(|cx| host.read(cx).dialog.clone())
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    /// A click on the element drawn under `selector`.
    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        draw(cx);
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn sharing_off_asks_first_then_turns_it_on_for_the_conversations_machine_and_shows_the_form(cx: &mut TestAppContext) {
        let fake = Fake::new(false);
        let calls = fake.calls.clone();
        let (host, cx) = open(cx, fake, "box/s-1");
        assert!(matches!(step(&host, cx), Step::OptIn { .. }), "off: the opt-in comes before the form");
        assert_eq!(*calls.lock().unwrap(), ["settings box"], "the machine that hosts the conversation is asked, not this computer");
        assert!(cx.debug_bounds("share-code").is_none());

        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(*calls.lock().unwrap(), ["settings box", "turn_on box"]);
        assert_eq!(step(&host, cx), Step::Form);
        assert!(events(&host, cx).is_empty(), "the dialog stays open");
    }

    #[gpui::test]
    fn escape_cancels_in_every_step_and_nothing_is_changed(cx: &mut TestAppContext) {
        let fake = Fake::new(false);
        let calls = fake.calls.clone();
        let (host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("escape");
        assert_eq!(events(&host, cx), [ShareDialogEvent::Close]);
        assert_eq!(*calls.lock().unwrap(), ["settings local"], "cancelling the opt-in turns nothing on");

        let fake = Fake::new(true);
        let calls = fake.calls.clone();
        let (host, cx) = open(cx, fake, "s-1");
        assert_eq!(step(&host, cx), Step::Form, "on: straight to the form");
        cx.simulate_keystrokes("escape");
        assert_eq!(events(&host, cx), [ShareDialogEvent::Close]);
        assert_eq!(*calls.lock().unwrap(), ["settings local"], "cancelling the form makes no share");
    }

    #[gpui::test]
    fn escape_and_the_scrim_do_nothing_while_a_call_is_on_its_way(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let created = fake.created.clone();
        let (host, cx) = open(cx, fake, "s-1");
        dialog(&host, cx).update(cx, |dialog, cx| dialog.create(cx));
        cx.simulate_keystrokes("escape");
        assert!(events(&host, cx).is_empty(), "Esc while Create is in flight does not close the dialog");
        assert!(matches!(step(&host, cx), Step::Made(_)), "the create finished and its share shows");
        assert_eq!(created.lock().unwrap().len(), 1);

        dialog(&host, cx).update(cx, |dialog, _| dialog.set_working(Some("Stopping...")));
        dialog(&host, cx).update(cx, |dialog, cx| dialog.dismiss(cx));
        assert!(events(&host, cx).is_empty(), "the scrim, the X and Cancel go through dismiss, which waits for the call");
        dialog(&host, cx).update(cx, |dialog, _| dialog.set_working(None));
        dialog(&host, cx).update(cx, |dialog, cx| dialog.dismiss(cx));
        assert_eq!(events(&host, cx), [ShareDialogEvent::Close], "and closes it once nothing is on its way");
    }

    #[gpui::test]
    fn two_clicks_make_a_link_for_one_guest_that_works_for_an_hour(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let created = fake.created.clone();
        *fake.made.lock().unwrap() = Some(linked(live_invite(), json!([])));
        let (host, cx) = open(cx, fake, "s-1");
        click(cx, "share-primary");
        assert_eq!(
            *created.lock().unwrap(),
            [json!({ "session": "s-1", "agent": "claude", "ends": "1h", "history": true, "tasks": true, "diff": true, "link": { "uses": 1, "expires": "one_hour" } })],
            "Share, then Create invite link: nothing to pick for one guest"
        );
        draw(cx);
        assert!(cx.debug_bounds("share-invite-link").is_some(), "the result is the link");
        cx.simulate_keystrokes("enter");
        assert_eq!(events(&host, cx), [ShareDialogEvent::Close], "Enter is Done once the link shows: the share keeps waiting");
    }

    #[gpui::test]
    fn the_form_shares_the_documents_the_tasks_and_the_diff_unless_they_are_switched_off(cx: &mut TestAppContext) {
        assert_eq!(super::project_of(&json!({ "repo": "acme/web" })).as_deref(), Some("acme/web"));
        assert_eq!(super::project_of(&json!({ "repo": "acme/web", "workspace": "local/workspace/ops" })), None, "an agent workspace has documents of its own");
        assert_eq!(super::project_of(&json!({ "repo": "" })), None, "a chat has no project");
        {
            let fake = Fake::new(true);
            let created = fake.created.clone();
            let (host, cx) = open(cx, fake, "s-1");
            dialog(&host, cx).update(cx, |dialog, cx| {
                dialog.has_repo = false;
                cx.notify();
            });
            draw(cx);
            assert!(cx.debug_bounds("share-diff-switch").is_none(), "a chat has no diff to show");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert_eq!(created.lock().unwrap()[0]["diff"], json!(false));
        }
        for off in [false, true] {
            let fake = Fake::new(true);
            let created = fake.created.clone();
            let (host, cx) = open(cx, fake, "s-1");
            dialog(&host, cx).update(cx, |dialog, cx| {
                dialog.project = Some("acme/web".to_owned());
                cx.notify();
            });
            draw(cx);
            if off {
                click(cx, "share-documents-switch");
                click(cx, "share-tasks-switch");
                click(cx, "share-diff-switch");
            }
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            let sent = created.lock().unwrap()[0].clone();
            assert_eq!((&sent["documents"], &sent["tasks"], &sent["diff"]), (&json!(!off), &json!(!off), &json!(!off)));
        }
    }

    #[gpui::test]
    fn every_choice_of_the_form_is_a_list_picked_by_keys_and_is_what_create_sends(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let created = fake.created.clone();
        let (host, cx) = open(cx, fake, "s-1");
        for (list, keys) in [("share-uses", "down down enter"), ("share-role", "up enter"), ("share-expires", "up enter"), ("share-ends", "down enter")] {
            click(cx, list);
            cx.simulate_keystrokes(keys);
        }
        click(cx, "share-history");
        assert!(events(&host, cx).is_empty() && created.lock().unwrap().is_empty(), "the keys went to the lists, not to the dialog");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            *created.lock().unwrap(),
            [json!({ "session": "s-1", "agent": "claude", "ends": "4h", "history": false, "tasks": true, "diff": true, "role": "viewer", "link": { "uses": 3, "expires": "ten_minutes" } })]
        );
    }

    #[gpui::test]
    fn a_pick_in_the_form_moves_nothing(cx: &mut TestAppContext) {
        let (_host, cx) = open(cx, Fake::new(true), "s-1");
        let parts = ["share-dialog-panel", "share-uses", "share-role", "share-expires", "share-ends", "share-history", "share-cancel", "share-primary"];
        let bounds = |cx: &mut VisualTestContext| {
            draw(cx);
            parts.map(|part| (part, cx.debug_bounds(part).unwrap_or_else(|| panic!("{part} is not drawn"))))
        };
        let before = bounds(cx);
        for list in ["share-uses", "share-role", "share-expires", "share-ends"] {
            click(cx, list);
            cx.simulate_keystrokes("up enter");
            assert_eq!(bounds(cx), before, "after a pick in {list}");
        }
    }

    #[gpui::test]
    fn a_share_with_a_code_shows_it_large_with_its_countdown(cx: &mut TestAppContext) {
        let (host, cx) = open(cx, Fake::new(true), "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let Step::Made(made) = step(&host, cx) else { panic!("an older daemon answers a code, and it shows") };
        draw(cx);
        assert!(cx.debug_bounds("share-code").is_some() && cx.debug_bounds("share-code-line").is_some());
        let start = issued(&made);
        dialog(&host, cx).update(cx, |dialog, cx| dialog.tick(start, cx));
        assert_eq!(code_line(&made, start), "Works once. Expires in 1:30 if nobody joins.");
        assert_eq!(code_line(&made, start + Duration::from_secs(30)), "Works once. Expires in 1:00 if nobody joins.");
    }

    #[gpui::test]
    fn the_role_select_offers_viewer_and_participant_only_and_keys_pick_the_one_create_sends(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let created = fake.created.clone();
        let (host, cx) = open(cx, fake, "s-1");
        draw(cx);
        let items =
            host.read_with(cx, |host, cx| host.dialog.read(cx).role.read(cx).items_for_test().iter().map(|i| (i.label.to_string(), i.detail.clone().map(|d| d.to_string()))).collect::<Vec<_>>());
        assert_eq!(
            items,
            [("Viewer".to_owned(), Some("Reads along. Can't write anything.".to_owned())), ("Participant".to_owned(), Some("Reads along and suggests messages. You approve each one.".to_owned())),],
            "only the roles that work, each with what it lets a guest do"
        );
        assert_eq!(host.read_with(cx, |host, cx| host.dialog.read(cx).picked_role(cx)), Role::Participant, "Participant is the default");

        click(cx, "share-role");
        cx.simulate_keystrokes("up enter");
        assert!(events(&host, cx).is_empty(), "the keys went to the list, not to the dialog");
        assert_eq!(host.read_with(cx, |host, cx| host.dialog.read(cx).picked_role(cx)), Role::Viewer);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            *created.lock().unwrap(),
            [json!({ "session": "s-1", "agent": "claude", "ends": "1h", "history": true, "tasks": true, "diff": true, "role": "viewer", "link": { "uses": 1, "expires": "one_hour" } })],
            "a pick leaves the keyboard on the dialog, so Enter makes the link"
        );
    }

    #[gpui::test]
    fn a_failed_create_shows_in_the_dialog_and_keeps_it_open_for_another_try(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        *fake.fail_create.lock().unwrap() = Some(failure("The code server did not answer."));
        let (created, fail) = (fake.created.clone(), fake.fail_create.clone());
        let (host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(step(&host, cx), Step::Form, "no link: still the form");
        let message = host.read_with(cx, |host, cx| host.dialog.read(cx).failure().map(|f| f.message.clone()));
        assert_eq!(message.as_deref(), Some("The code server did not answer."));
        assert!(events(&host, cx).is_empty(), "the dialog stays open");

        *fail.lock().unwrap() = None;
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(matches!(step(&host, cx), Step::Made(_)));
        assert_eq!(created.lock().unwrap().len(), 2);
        assert!(host.read_with(cx, |host, cx| host.dialog.read(cx).failure().is_none()), "the error clears with the next try");
    }

    #[gpui::test]
    fn done_is_the_primary_and_stop_sharing_asks_before_it_ends_the_share_by_its_machine_qualified_id(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let calls = fake.calls.clone();
        let (host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(cx);
        let (done, stop) = (cx.debug_bounds("share-primary").expect("Done is drawn"), cx.debug_bounds("share-stop").expect("Stop sharing is drawn"));
        assert!(cx.debug_bounds("share-cancel").is_none(), "no Cancel once the share shows: Done is the dismissing action and the primary");
        assert!(stop.bottom() <= done.top(), "Stop sharing is in the body, not the footer: {stop:?} {done:?}");

        click(cx, "share-stop");
        assert!(host.read_with(cx, |host, cx| host.dialog.read(cx).confirming_stop()), "Stop sharing asks first");
        assert!(calls.lock().unwrap().iter().all(|call| !call.starts_with("stop")), "the click ended nothing");
        draw(cx);
        assert!(cx.debug_bounds("share-stop-panel").is_some(), "the question is a narrow confirm card");
        assert!(cx.debug_bounds("share-stop-confirm").is_some() && cx.debug_bounds("share-stop-cancel").is_some());

        cx.simulate_keystrokes("escape");
        assert!(!host.read_with(cx, |host, cx| host.dialog.read(cx).confirming_stop()), "Esc answers no and goes back to the share");
        assert!(events(&host, cx).is_empty(), "and the dialog is still open");
        assert!(calls.lock().unwrap().iter().all(|call| !call.starts_with("stop")));

        click(cx, "share-stop");
        click(cx, "share-stop-confirm");
        assert_eq!(calls.lock().unwrap().last().map(String::as_str), Some("stop local/sh-1"));
        assert_eq!(events(&host, cx), [ShareDialogEvent::Stopped("local/sh-1".into())]);
    }

    #[gpui::test]
    fn enter_on_the_stop_question_ends_the_share(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let calls = fake.calls.clone();
        let (host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        click(cx, "share-stop");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(calls.lock().unwrap().last().map(String::as_str), Some("stop local/sh-1"));
        assert_eq!(events(&host, cx), [ShareDialogEvent::Stopped("local/sh-1".into())]);
    }

    #[gpui::test]
    fn a_guest_who_asks_has_allow_and_deny_in_the_code_step(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let (calls, known) = (fake.calls.clone(), fake.known.clone());
        let (host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("share-allow-1").is_none(), "nobody asks yet");

        *known.lock().unwrap() = Some(share("pending", mia_asks()));
        dialog(&host, cx).update(cx, |_, cx| cx.notify());
        click(cx, "share-allow-1");
        assert_eq!(calls.lock().unwrap().last().map(String::as_str), Some("allow local/sh-1 1"));
        click(cx, "share-deny-1");
        assert_eq!(calls.lock().unwrap().last().map(String::as_str), Some("deny local/sh-1 1"));
        assert!(events(&host, cx).is_empty(), "answering leaves the dialog open");
    }

    #[gpui::test]
    fn the_asking_row_shows_the_cleaned_name_and_the_check_words(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let known = fake.known.clone();
        let (host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let spoof = json!([{ "id": 1, "name": "Mi\u{202e}a\u{200b}", "state": "requesting", "words": ["am\u{200b}ber", "\u{202e}tiger"] }]);
        *known.lock().unwrap() = Some(share("pending", spoof));
        dialog(&host, cx).update(cx, |_, cx| cx.notify());
        draw(cx);
        assert!(cx.debug_bounds("share-asking-words-1").is_some(), "the words are in the row, as in the toast");
        let made = share("pending", json!([{ "id": 1, "name": "Mi\u{202e}a\u{200b}", "state": "requesting", "words": ["am\u{200b}ber", "\u{202e}tiger"] }]));
        let guest = &made.guests[0];
        assert_eq!((guest.shown_name().as_str(), guest.request_line().as_str()), ("Mia", "Joins as Participant. Words: amber-tiger"));
        assert_eq!(waiting_line(&made), "Mia is waiting for your answer.", "the line under the code cleans the name too");
        let in_now = share("live", json!([{ "id": 2, "name": "\u{202e}Jo\u{200b}", "state": "allowed", "words": [] }]));
        assert_eq!(waiting_line(&in_now), "Shared with Jo.");
    }

    #[gpui::test]
    fn copied_goes_back_to_copy_after_a_moment(cx: &mut TestAppContext) {
        let (host, cx) = open(cx, Fake::new(true), "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        click(cx, "share-copy-code");
        assert!(host.read_with(cx, |host, cx| host.dialog.read(cx).copied()), "the click says Copied");
        cx.executor().advance_clock(crate::ui::copy_button::SHOWN);
        cx.run_until_parked();
        assert!(!host.read_with(cx, |host, cx| host.dialog.read(cx).copied()), "and it takes the word back");
    }

    #[test]
    fn the_countdown_reads_minutes_and_seconds_and_ends_at_zero() {
        assert_eq!(countdown(Duration::from_secs(90)).as_deref(), Some("1:30"));
        assert_eq!(countdown(Duration::from_millis(5_001)).as_deref(), Some("0:06"), "a part of a second counts up");
        assert_eq!(countdown(Duration::ZERO), None);
        let made = share("pending", json!([]));
        assert_eq!(code_line(&made, issued(&made) + Duration::from_secs(200)), "The code expired.");
    }

    #[test]
    fn the_countdown_follows_the_time_left_the_host_sent_and_never_the_wall_clock() {
        let mut view = json!({ "id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": "pending", "code": "4821-7730", "code_expires_in_ms": 61_000u64 });
        let arrived = Instant::now();
        let made = serde_json::from_value::<Share>(view.clone()).unwrap().anchored(arrived);
        assert_eq!(code_line(&made, arrived), "Works once. Expires in 1:01 if nobody joins.");
        assert_eq!(code_line(&made, arrived + Duration::from_secs(1)), "Works once. Expires in 1:00 if nobody joins.");
        view["code_expires_in_ms"] = Value::Null;
        let open = serde_json::from_value::<Share>(view).unwrap().anchored(arrived);
        assert_eq!(code_line(&open, arrived + Duration::from_secs(10_000)), "Works once.", "a code without an expiry shows none");
    }

    #[test]
    fn the_opt_in_names_the_machine_and_the_relay_host() {
        assert_eq!(relay_name("https://relay.ktrlr.app/path?x=1"), "relay.ktrlr.app");
        assert!(opt_in_words("local", "https://relay.ktrlr.app").starts_with("Sharing is off on this computer."));
        assert!(opt_in_words("box", "https://relay.ktrlr.app").starts_with("Sharing is off on box."));
        assert!(opt_in_words("box", "https://relay.ktrlr.app").contains("goes through relay.ktrlr.app, which can't read it"));
        assert!(opt_in_words("box", "").contains("goes through a relay, which can't read it"), "no relay address still reads as a sentence");
    }

    #[gpui::test]
    fn the_opt_in_with_no_relay_address_still_reads_as_a_sentence(cx: &mut TestAppContext) {
        let mut fake = Fake::new(false);
        fake.relay = "";
        let (host, cx) = open(cx, fake, "s-1");
        let Step::OptIn { relay } = step(&host, cx) else { panic!("off: the opt-in") };
        assert_eq!(relay, "");
        draw(cx);
        assert!(opt_in_words("local", &relay).contains("a relay"));
    }

    #[test]
    fn the_words_promise_only_what_sharing_does_now() {
        assert_eq!(LINK_INTRO, "Anyone with the link can ask to join. You allow each guest.");
        let waiting = waiting_line(&share("pending", json!([])));
        assert_eq!(waiting, "Waiting for a guest. You allow each guest before they get in.");
        for words in [LINK_INTRO, waiting.as_str()] {
            assert!(!words.contains("suggest") && !words.contains("message") && !words.contains("approve"), "guests cannot write yet: {words}");
        }
    }

    #[test]
    fn the_line_under_the_code_follows_the_guests() {
        assert!(waiting_line(&share("pending", json!([]))).starts_with("Waiting for a guest."));
        assert_eq!(waiting_line(&share("pending", mia_asks())), "Mia is waiting for your answer.");
        let in_now = share("live", json!([{ "id": 1, "name": "Mia", "state": "allowed", "words": ["amber", "tiger"] }]));
        assert_eq!(waiting_line(&in_now), "Shared with Mia.");
        assert_eq!(waiting_line(&share("ended", json!([]))), "");
    }

    fn without_code(why: Option<CodeOff>, guests: Value) -> Share {
        let mut off = share("pending", guests);
        off.code = None;
        off.link = None;
        off.code_expires_in_ms = None;
        off.code_deadline = None;
        off.code_off = why;
        off
    }

    #[test]
    fn a_code_that_is_off_says_why_in_plain_words() {
        let now = Instant::now();
        assert_eq!(code_line(&without_code(Some(CodeOff::WrongCode), json!([])), now), WRONG_CODE);
        assert_eq!(WRONG_CODE, "Someone tried this code with the wrong words, so it is off. Nobody got in. Make a new invite and send it.");
        assert!(code_line(&without_code(Some(CodeOff::Expired), json!([])), now).starts_with("Nobody used the code in time"));
        assert!(code_line(&without_code(Some(CodeOff::Failed), json!([])), now).starts_with("The code stopped working"));
        assert_eq!(code_line(&without_code(None, mia_asks()), now), "A guest used the code.", "a code a guest used is not an error");
        assert_eq!(
            waiting_line(&without_code(Some(CodeOff::WrongCode), json!([]))),
            "Waiting for a guest. You allow each guest before they get in.",
            "the wrong guess is not a guest finishing to join"
        );
    }

    #[gpui::test]
    fn a_share_whose_code_is_off_offers_new_invite_which_asks_for_the_guests_and_makes_a_link(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let (calls, known, invited) = (fake.calls.clone(), fake.known.clone(), fake.invited.clone());
        let (host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("share-new-invite").is_none(), "a code is out: nothing to make");

        *known.lock().unwrap() = Some(without_code(Some(CodeOff::WrongCode), json!([])));
        draw(cx);
        assert!(cx.debug_bounds("share-new-invite").is_some() && cx.debug_bounds("share-stop").is_some(), "the wrong guess shows New invite beside Stop sharing");
        assert!(cx.debug_bounds("share-copy-code").is_some(), "and the copy buttons stay in place, faded");
        click(cx, "share-new-invite");
        assert!(calls.lock().unwrap().iter().all(|call| !call.starts_with("invite")), "New invite asks for the guests first");
        draw(cx);
        assert!(cx.debug_bounds("share-uses").is_some() && cx.debug_bounds("share-role").is_some() && cx.debug_bounds("share-expires").is_some());
        assert!(cx.debug_bounds("share-ends").is_none() && cx.debug_bounds("share-history").is_none(), "the share has its end and its history already");

        click(cx, "share-uses");
        cx.simulate_keystrokes("down enter");
        *invited.lock().unwrap() = Some(linked(live_invite(), json!([])));
        *known.lock().unwrap() = None;
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(calls.lock().unwrap().last().map(String::as_str), Some("invite local/sh-1 participant 2 one_hour"), "share.invite by the share's machine-qualified id, always with a link");
        draw(cx);
        assert!(cx.debug_bounds("share-invite-link").is_some() && cx.debug_bounds("share-new-invite").is_none(), "the new link shows and the button goes");
        assert!(events(&host, cx).is_empty());
    }

    fn guests_in(count: u8) -> Value {
        (1..=count).map(|id| json!({ "id": id, "name": format!("Guest {id}"), "state": "allowed", "words": ["a", "b"] })).collect()
    }

    #[gpui::test]
    fn new_invite_offers_only_the_places_left_and_fades_at_four_guests(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let known = fake.known.clone();
        *fake.shared.lock().unwrap() = Some(without_code(None, guests_in(2)));
        let (host, cx) = open(cx, fake, "s-1");
        assert!(matches!(step(&host, cx), Step::Invite(_)), "nothing is out: the dialog opens on the form");
        let counts = host.read_with(cx, |host, cx| host.dialog.read(cx).uses.read(cx).items_for_test().iter().map(|item| item.value.to_string()).collect::<Vec<_>>());
        assert_eq!(counts, ["1", "2"], "two guests are in, so a link has room for two more");

        let fake = Fake::new(true);
        *fake.shared.lock().unwrap() = Some(without_code(None, guests_in(4)));
        *known.lock().unwrap() = None;
        let (host, cx) = open(cx, fake, "s-1");
        click(cx, "share-new-invite");
        assert!(matches!(step(&host, cx), Step::Made(_)), "four guests hold every place: the button is faded and opens no form");
        assert!(cx.debug_bounds("share-new-invite").is_some(), "and it stays");
    }

    #[gpui::test]
    fn share_on_a_conversation_whose_link_works_shows_that_link(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let calls = fake.calls.clone();
        *fake.shared.lock().unwrap() = Some(linked(live_invite(), json!([])));
        let (_host, cx) = open(cx, fake, "s-1");
        draw(cx);
        assert!(cx.debug_bounds("share-invite-link").is_some());
        assert_eq!(*calls.lock().unwrap(), ["settings local"], "nothing is made");
    }

    const LINK: &str = "ktrlr://join#invite-k7m2qxabcdefghijklmnopqrstuvwxyz234567abcdefghijkl";

    #[gpui::test]
    fn a_share_made_or_ended_elsewhere_while_the_form_is_open_moves_the_dialog_to_what_works(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let (shared, fails) = (fake.shared.clone(), fake.fail_create.clone());
        let (host, cx) = open(cx, fake, "s-1");
        *shared.lock().unwrap() = Some(linked(live_invite(), json!([])));
        *fails.lock().unwrap() = Some(failure("This conversation is already shared."));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(matches!(step(&host, cx), Step::Made(_)), "the link that is on shows, not a form that conflicts on every try");
        assert!(dialog(&host, cx).read_with(cx, |dialog, _| dialog.failure().is_some()), "and it says why the picks were not used");

        let fake = Fake::new(true);
        let (shared, fails) = (fake.shared.clone(), fake.fail_create.clone());
        *shared.lock().unwrap() = Some(without_code(None, json!([])));
        let (host, cx) = open(cx, fake, "s-1");
        assert!(matches!(step(&host, cx), Step::Invite(_)));
        *shared.lock().unwrap() = None;
        *fails.lock().unwrap() = Some(failure("This share has ended."));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(step(&host, cx), Step::Form, "the next try makes a new share");
    }

    #[gpui::test]
    fn share_shows_a_guest_who_asks_before_it_asks_for_another_link(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        *fake.shared.lock().unwrap() = Some(without_code(None, mia_asks()));
        let (_host, cx) = open(cx, fake, "s-1");
        draw(cx);
        assert!(cx.debug_bounds("share-allow-1").is_some(), "the guest waits for Allow or Deny");
        assert!(cx.debug_bounds("share-new-invite").is_some(), "another link is one click away");
    }

    fn live_invite() -> Value {
        json!({ "role": "viewer", "uses": 4, "used": 1, "expires_in_ms": 3_492_000u64, "denials": 0 })
    }

    fn linked(invite: Value, guests: Value) -> Share {
        serde_json::from_value::<Share>(
            json!({ "id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": "pending", "history": true, "created_at": 1, "guests": guests, "invite": invite }),
        )
        .unwrap()
        .anchored(Instant::now())
    }

    #[gpui::test]
    fn a_link_share_shows_the_link_cut_short_with_copy_link_and_turn_off_and_copy_hands_out_the_whole_link(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let (calls, made) = (fake.calls.clone(), fake.made.clone());
        *made.lock().unwrap() = Some(linked(live_invite(), json!([])));
        let (host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("share-invite-link").is_some() && cx.debug_bounds("share-invite-line").is_some(), "the link has its slot and its line");
        assert!(cx.debug_bounds("share-code").is_none() && cx.debug_bounds("share-copy-code").is_none(), "no code is drawn for a link");
        assert!(INVITE_SHOWN.ends_with('\u{2026}') && !INVITE_SHOWN.contains("k7m2qx"), "the dialog draws no part of the secret");

        click(cx, "share-copy-invite");
        cx.run_until_parked();
        assert_eq!(calls.lock().unwrap().last().map(String::as_str), Some("link local/sh-1"), "Copy asks share.link by the share's machine-qualified id");
        assert_eq!(cx.update(|_, cx| cx.read_from_clipboard()).and_then(|item| item.text()).as_deref(), Some(LINK), "Copy copies the whole link");
        assert!(host.read_with(cx, |host, cx| host.dialog.read(cx).copied()));

        click(cx, "share-turn-off-invite");
        assert_eq!(calls.lock().unwrap().last().map(String::as_str), Some("uninvite local/sh-1"), "Turn off is share.uninvite by the share's machine-qualified id");
        assert!(events(&host, cx).is_empty(), "the dialog stays open: guests who are in stay");
    }

    #[gpui::test]
    fn an_invite_that_is_off_fades_its_buttons_in_place_and_new_invite_starts_at_one_guest_with_the_last_role(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let (calls, made, known, invited) = (fake.calls.clone(), fake.made.clone(), fake.known.clone(), fake.invited.clone());
        *made.lock().unwrap() = Some(linked(live_invite(), json!([])));
        *invited.lock().unwrap() = Some(linked(live_invite(), json!([])));
        let (_host, cx) = open(cx, fake, "s-1");
        click(cx, "share-uses");
        cx.simulate_keystrokes("down down enter");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(cx);
        let copy = cx.debug_bounds("share-copy-invite").unwrap();
        assert!(cx.debug_bounds("share-new-invite").is_none(), "a link that works needs no new one");

        let mut off = live_invite();
        off["off"] = json!("used_up");
        *known.lock().unwrap() = Some(linked(off, json!([])));
        draw(cx);
        assert_eq!(cx.debug_bounds("share-copy-invite"), Some(copy), "the buttons stay where they were");
        let before = calls.lock().unwrap().len();
        click(cx, "share-turn-off-invite");
        assert_eq!(calls.lock().unwrap().len(), before, "a link that is off has nothing to turn off");
        click(cx, "share-new-invite");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(calls.lock().unwrap().last().map(String::as_str), Some("invite local/sh-1 viewer 1 one_hour"));
    }

    #[gpui::test]
    fn a_link_whose_room_someone_else_holds_offers_new_invite_in_the_footer(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let (made, known) = (fake.made.clone(), fake.known.clone());
        *made.lock().unwrap() = Some(linked(live_invite(), json!([])));
        let (_host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("share-new-invite").is_none(), "a link that works needs no new one");

        let mut taken = live_invite();
        taken["taken"] = json!(true);
        *known.lock().unwrap() = Some(linked(taken, json!([])));
        draw(cx);
        assert!(cx.debug_bounds("share-new-invite").is_some(), "its line says to make a new invite, so the button is there");
    }

    #[test]
    fn an_answer_with_no_link_is_no_link() {
        assert_eq!(super::super::state::link_of(&json!({ "link": LINK })).as_deref(), Some(LINK));
        for answer in [json!({}), json!({ "link": "" }), json!({ "link": null })] {
            assert_eq!(super::super::state::link_of(&answer), None, "{answer}");
        }
    }

    #[test]
    fn the_line_under_the_link_says_where_it_stands_and_why_it_is_off() {
        let now = Instant::now();
        let made = linked(live_invite(), json!([]));
        let invite = made.invite.clone().unwrap();
        assert_eq!(invite_line(&made, &invite, now), "Viewer. 1 of 4 used. Expires in 58:12.");
        assert_eq!(invite_line(&made, &invite, now + Duration::from_secs(3_500)), "The invite expired.");
        let mut forever = invite.clone();
        forever.deadline = None;
        assert_eq!(invite_line(&made, &forever, now), "Viewer. 1 of 4 used. Lasts as long as the share.");
        let one = Invite { uses: 1, off: Some(InviteOff::UsedUp), ..invite.clone() };
        assert_eq!(invite_line(&made, &one, now), "The invite let in its guest. Make a new one for more.");
        for (off, words) in [
            (InviteOff::Expired, "The invite expired. Make a new invite for more guests."),
            (InviteOff::UsedUp, "The invite let in all 4 guests. Make a new one for more."),
            (InviteOff::Off, "You turned the invite off. Guests who are in stay."),
            (InviteOff::Denials, "5 guests were denied or failed to join. Make a new invite."),
        ] {
            let mut gone = invite.clone();
            (gone.off, gone.denials) = (Some(off), 5);
            assert_eq!(invite_line(&made, &gone, now), words);
        }
        assert_eq!(invite_left_words(Duration::from_secs(4 * 3600)), "4 h");
        assert_eq!(invite_left_words(Duration::from_secs(3600 + 5 * 60)), "1 h 5 min");
        assert_eq!(invite_left_words(Duration::from_secs(3600)), "60:00", "an hour still reads as minutes");
        assert_eq!(waiting_line(&made), LINK_INTRO, "a link share is not a guest finishing to join");
        assert_eq!(LinkExpires::default(), LinkExpires::OneHour);
    }
}
