//! The People pane of a share: who is in it and with which role, the invite, when it ends, and Stop sharing or Leave. On the host's side
//! every control is here (Allow and Deny, the role, Remove, the invite link, +1 hour); a guest reads the same list and can leave. The
//! pane reads the daemon's word (`daemon::with_sharing`) and asks the window to do each thing through its events.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::commands::Level;
use super::dialog::{countdown, invite_left_words};
use super::proposals::revealed_name;
use super::state::{DeciderKind, Guest, GuestState, HeldFile, Invite, InviteOff, MAX_GUESTS, Role, Share, ends_in_words, initials_of, shown_name};
use super::{JoinedView, Shares};
use crate::conversation_view::space;
use crate::daemon;
use crate::settings::{color as c, z};
use crate::ui::guest_avatar::guest_avatar;
use crate::ui::setting::{self, ABOUT_LINE, GAP, PAD_X, PAD_Y, ROW_MIN, TEXT_GAP};
use crate::ui::{self, Button, ButtonKind, Icon, Select, SelectEvent, SelectItem, sidebar_icons, tokens};

/// The view name in layouts.
pub const VIEW: &str = "share-people";
/// How long a button waits after a click before it takes another: the answer normally comes back as news well before.
pub const ANSWER_WAIT: Duration = Duration::from_secs(3);
/// The widest the pane's content grows.
const CONTENT: f32 = 560.0;
/// A row whose words would get less than this puts its buttons under them.
const WORDS_MIN: f32 = 180.0;
/// The role list's control: its longest role in full, with the chevron.
const ROLE_CONTROL: f32 = 124.0;
/// The open role list: wide enough that each explanation wraps to two or three lines.
const ROLE_LIST: f32 = 260.0;
const EXTEND: &str = "extend";
const DOCUMENTS: &str = "documents";
const TASKS: &str = "tasks";
const DIFF: &str = "diff";
const COPY_LINK: &str = "copy-link";
const TURN_OFF_LINK: &str = "turn-off-link";

#[derive(Clone, Debug, PartialEq)]
pub enum PeopleEvent {
    Answer {
        guest: u8,
        allow: bool,
    },
    /// The window asks before it runs `share.remove`. `name` is the guest's name as the screens show it.
    Remove {
        guest: u8,
        name: String,
    },
    SetRole {
        guest: u8,
        role: Role,
    },
    /// Opens the Share form, which asks for the guests and the role of a new link.
    Invite {
        session: String,
        agent: String,
    },
    CopyLink,
    TurnOffLink,
    /// Shows the guests the documents of the project, or takes them away.
    ShowDocuments(bool),
    /// Shows the guests the tasks of the session, or takes them away.
    ShowTasks(bool),
    /// Shows the guests the diff of the session, or takes it away.
    ShowDiff(bool),
    /// Shows the guests one diff file held back because it looks like a key. `version` is the content the host saw.
    ShowHeld {
        path: String,
        version: String,
    },
    Extend,
    /// The window asks before it runs `share.stop`.
    Stop,
    /// A pick in the Commands list. The window asks before Skip all permissions, each time.
    SetLevel(Level),
    /// Stop on the Commands row while the agent may still run in its mode that never asks: the window asks, then closes the agent.
    StopAgent {
        session: String,
        agent: String,
    },
    Leave,
}

impl EventEmitter<PeopleEvent> for PeopleView {}

enum Shown {
    Hosted(Share),
    Joined(JoinedView),
}

pub struct PeopleView {
    /// The share with its machine: `local/sh-1` hosted, `local/sj-1` joined.
    share: String,
    /// What the pane counts its times against.
    now: Instant,
    /// The role list of each guest who has one, by guest.
    selects: HashMap<u8, (Entity<Select>, Subscription)>,
    /// The Commands list of a hosted share whose agent asks.
    level_select: Option<(Entity<Select>, Subscription)>,
    /// A level picked here that the daemon has not confirmed yet.
    level_pick: Option<Level>,
    /// Why the last level change failed, until the next pick.
    level_error: Option<String>,
    /// Roles picked here that the daemon has not confirmed yet: the list shows the pick until the news agrees or the call fails.
    picks: HashMap<u8, Role>,
    /// Why the last role change of a guest failed, until the next pick.
    errors: HashMap<u8, String>,
    /// Guests whose Allow or Deny was clicked: the buttons wait for the news, so a second click is not a second call.
    answering: BTreeSet<u8>,
    /// Other clicks that wait for the news, by the call they made.
    calls: BTreeSet<&'static str>,
    /// Held files whose Show to guests was clicked, as path and version, until the news or the wait ends.
    held_shown: BTreeSet<(String, String)>,
    /// Counts the copies that reached the clipboard; Copied shows while the newest one is fresh.
    copies: u32,
    copied: Option<u32>,
    scroll: ScrollHandle,
    _watch: Task<()>,
    _clock: Option<Task<()>>,
    _keys: Subscription,
}

impl PeopleView {
    pub fn new(share: String, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let weak = cx.entity().downgrade();
        // The select's keys come before the actions its search field binds.
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let taken = weak.update(cx, |this, cx| {
                let selects: Vec<Entity<Select>> = this.selects.values().chain(&this.level_select).map(|(select, _)| select.clone()).collect();
                selects.iter().any(|select| select.update(cx, |select, cx| select.handle_key(&event.keystroke, window, cx)))
            });
            if taken.unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        // Under test the clock is moved by hand.
        let clock = (!cfg!(test)).then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |this: &mut Self, cx| this.tick(Instant::now(), cx)).is_err() {
                        break;
                    }
                }
            })
        });
        PeopleView {
            share,
            now: Instant::now(),
            selects: HashMap::new(),
            level_select: None,
            level_pick: None,
            level_error: None,
            picks: HashMap::new(),
            errors: HashMap::new(),
            answering: BTreeSet::new(),
            calls: BTreeSet::new(),
            held_shown: BTreeSet::new(),
            copies: 0,
            copied: None,
            scroll: ScrollHandle::new(),
            _watch: daemon::watch_view(cx, Self::follow),
            _clock: clock,
            _keys: keys,
        }
    }

    pub fn share(&self) -> &str {
        &self.share
    }

    fn shown(&self) -> Option<Shown> {
        daemon::with_sharing(|shares, joined| hosted(shares, &self.share).map(Shown::Hosted).or_else(|| joined.get(&self.share).cloned().map(Shown::Joined)))
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let guests = daemon::with_shares(|shares| hosted(shares, &self.share).map(|s| s.guests).unwrap_or_default());
        let has_list = |id: &u8| guests.iter().any(|g| g.id == *id && has_role_list(g.state));
        self.selects.retain(|id, _| has_list(id));
        self.picks.retain(|id, _| has_list(id));
        self.errors.retain(|id, _| has_list(id));
        self.answering.retain(|id| guests.iter().any(|g| g.id == *id && g.state == GuestState::Requesting));
        self.now = Instant::now();
        cx.notify();
    }

    /// Moves the pane's clock. It draws again only while something on it counts down.
    pub fn tick(&mut self, now: Instant, cx: &mut Context<Self>) {
        self.now = now;
        let counts = match self.shown() {
            Some(Shown::Hosted(share)) => {
                share.ends_deadline.is_some() || share.guests.iter().any(|g| g.lost_deadline.is_some()) || share.invite.as_ref().is_some_and(|i| i.is_live() && i.deadline.is_some())
            }
            Some(Shown::Joined(view)) => view.ends_at.is_some() && !view.is_over(),
            None => false,
        };
        if counts {
            cx.notify();
        }
    }

    fn answer(&mut self, guest: u8, allow: bool, cx: &mut Context<Self>) {
        if !self.answering.insert(guest) {
            return;
        }
        cx.emit(PeopleEvent::Answer { guest, allow });
        self.release_later(cx, move |this| {
            this.answering.remove(&guest);
        });
    }

    /// Emits `event` unless the last click of the same `call` still waits for its news.
    fn call(&mut self, call: &'static str, event: PeopleEvent, cx: &mut Context<Self>) {
        if !self.calls.insert(call) {
            return;
        }
        cx.emit(event);
        self.release_later(cx, move |this| {
            this.calls.remove(call);
        });
    }

    fn release_later(&mut self, cx: &mut Context<Self>, release: impl FnOnce(&mut Self) + 'static) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ANSWER_WAIT).await;
            let _ = this.update(cx, |this, cx| {
                release(this);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The window wrote the invite link to the clipboard.
    pub fn link_copied(&mut self, cx: &mut Context<Self>) {
        self.copies += 1;
        let copy = self.copies;
        self.copied = Some(copy);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ui::copy_button::SHOWN).await;
            let _ = this.update(cx, |this, cx| {
                if this.copied == Some(copy) {
                    this.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// A `share.role` call failed: the list shows the daemon's role again and the guest's row says why.
    pub fn role_failed(&mut self, guest: u8, why: &str, cx: &mut Context<Self>) {
        self.picks.remove(&guest);
        self.errors.insert(guest, why.to_owned());
        cx.notify();
    }

    /// The person took the Skip pick back, or `share.level` failed (`why`): the list shows the daemon's level again.
    pub fn level_failed(&mut self, why: Option<&str>, cx: &mut Context<Self>) {
        self.level_pick = None;
        self.level_error = why.map(str::to_owned);
        cx.notify();
    }

    /// The Commands list, kept in step with the daemon's level, except while a pick waits for its answer.
    fn level_list(&mut self, share: &Share, level: Level, window: &mut Window, cx: &mut Context<Self>) -> Entity<Select> {
        let items: Vec<SelectItem> = share.levels.iter().map(|l| SelectItem::new(l.word(), l.label()).detail(l.detail(share.skip_mode.as_deref()))).collect();
        let select = match &self.level_select {
            Some((select, _)) => select.clone(),
            None => {
                let select = cx.new(|cx| {
                    let mut select = Select::new("share-people-level", window, cx);
                    select.set_compact(true);
                    select.wrap_details(z(ROLE_LIST));
                    select
                });
                let picked = cx.subscribe(&select, |this, _, SelectEvent::Change(item), cx| {
                    if let Some(level) = Level::from_word(&item.value) {
                        this.level_error = None;
                        this.level_pick = Some(level);
                        cx.emit(PeopleEvent::SetLevel(level));
                        cx.notify();
                    }
                });
                self.level_select = Some((select.clone(), picked));
                select
            }
        };
        select.update(cx, |select, cx| select.set_items(items, cx));
        if self.level_pick == Some(level) {
            self.level_pick = None;
        }
        let wanted = self.level_pick.unwrap_or(level);
        if select.read(cx).selected().and_then(|item| Level::from_word(&item.value)) != Some(wanted) {
            select.update(cx, |select, cx| select.set_selected(Some(SelectItem::new(wanted.word(), wanted.label())), cx));
        }
        select
    }

    /// Who answers the agent. An older daemon's share has no row.
    fn commands_row(&mut self, share: &Share, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let level = share.level?;
        let select = self.level_list(share, level, window, cx);
        let owes = share.skip_state.is_some_and(|state| state.owes_restore());
        let (note, tone) = match (&self.level_error, &share.level_note) {
            (Some(error), _) => (Some(error.clone()), ui::danger()),
            (None, Some(note)) => (Some(note.clone()), if owes || level == Level::Skip { c("warning") } else { c("dim") }),
            (None, None) => (None, c("dim")),
        };
        let words = words("Commands", self.level_pick.unwrap_or(level).detail(share.skip_mode.as_deref())).when_some(note, |d, note| d.child(line("share-people-level-note".to_owned(), note, tone)));
        let (session, agent) = (share.session.clone(), share.agent.clone());
        let stop = owes.then(|| {
            Button::new("share-people-stop-agent", "Stop agent", ButtonKind::Secondary)
                .compact()
                .danger_ink()
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(PeopleEvent::StopAgent { session: session.clone(), agent: agent.clone() })))
                .into_any_element()
        });
        let icon = if level == Level::Skip || owes { Icon::ShieldOff } else { Icon::Shield };
        Some(row("share-people-commands".to_owned(), tile(icon), words, stop.into_iter().chain([div().flex_none().w(z(ROLE_LIST)).child(select).into_any_element()]).collect()))
    }

    /// Drops a pick the person took back, so the list shows the daemon's role again.
    pub fn forget_pick(&mut self, guest: u8, cx: &mut Context<Self>) {
        self.picks.remove(&guest);
        cx.notify();
    }

    /// Opens a guest's role list, as a click on it does.
    pub fn open_role_list(&mut self, guest: u8, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(Shown::Hosted(share)) = self.shown() else { return Err("only the host of a share sets roles".to_owned()) };
        let found = share.guest(guest).filter(|g| has_role_list(g.state)).ok_or_else(|| format!("guest {guest} has no role list"))?;
        let select = self.role_select(found, window, cx);
        select.update(cx, |select, cx| select.open("", window, cx));
        Ok(())
    }

    /// The guest's role list, kept in step with the role the daemon last said, except while a pick waits for its answer.
    fn role_select(&mut self, guest: &Guest, window: &mut Window, cx: &mut Context<Self>) -> Entity<Select> {
        let id = guest.id;
        if !self.selects.contains_key(&id) {
            let select = cx.new(|cx| {
                let mut select = Select::new(format!("share-people-role-{id}"), window, cx);
                select.set_compact(true);
                select.wrap_details(z(ROLE_LIST));
                select.set_items(Role::HOSTABLE.into_iter().map(|role| SelectItem::new(role.word(), role.label()).detail(role.detail())).collect(), cx);
                select
            });
            let picked = cx.subscribe(&select, move |this, _, SelectEvent::Change(item), cx| {
                if let Some(role) = Role::from_hosted_word(&item.value) {
                    this.errors.remove(&id);
                    this.picks.insert(id, role);
                    cx.emit(PeopleEvent::SetRole { guest: id, role });
                    cx.notify();
                }
            });
            self.selects.insert(id, (select, picked));
        }
        if self.picks.get(&id) == Some(&guest.role) {
            self.picks.remove(&id);
        }
        let select = self.selects[&id].0.clone();
        let wanted = self.picks.get(&id).copied().or_else(|| Role::HOSTABLE.into_iter().find(|role| *role == guest.role));
        if select.read(cx).selected().and_then(|item| Role::from_hosted_word(&item.value)) != wanted {
            select.update(cx, |select, cx| select.set_selected(wanted.map(|role| SelectItem::new(role.word(), role.label())), cx));
        }
        select
    }

    fn guest_row(&mut self, share: &Share, guest: &Guest, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = guest.id;
        let status = status_words(guest, share.waiting_of(id), share.lost_left(id, self.now), self.errors.get(&id).map(String::as_str));
        let failed = self.errors.contains_key(&id);
        let (about, controls): (String, Vec<AnyElement>) = if guest.state == GuestState::Requesting {
            let waits = self.answering.contains(&id);
            let button = |id: String, label: &'static str, kind| Button::new(SharedString::from(id), label, kind).compact().disabled(waits);
            let deny = button(format!("share-people-deny-{id}"), "Deny", ButtonKind::Secondary).on_click(cx.listener(move |this, _, _, cx| this.answer(id, false, cx)));
            let allow = button(format!("share-people-allow-{id}"), "Allow", ButtonKind::Primary).on_click(cx.listener(move |this, _, _, cx| this.answer(id, true, cx)));
            ("Wants to join".to_owned(), vec![deny.into_any_element(), allow.into_any_element()])
        } else {
            let name = guest.shown_name();
            let select = self.role_select(guest, window, cx);
            let remove = Button::new(SharedString::from(format!("share-people-remove-{id}")), "Remove", ButtonKind::Secondary)
                .compact()
                .danger_ink()
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(PeopleEvent::Remove { guest: id, name: name.clone() })));
            (guest.role_now().to_owned(), vec![div().flex_none().w(z(ROLE_CONTROL)).child(select).into_any_element(), remove.into_any_element()])
        };
        let words = words(guest.shown_name(), about)
            .when_some(answer_words(share, guest), |d, words| d.child(line(format!("share-people-answers-{id}"), words, c("dim"))))
            .child(line(format!("share-people-status-{id}"), status, if failed { ui::danger() } else { c("dim") }))
            .when(guest.state == GuestState::Lost, |d| d.opacity(tokens::fade::INACTIVE));
        let avatar = guest_avatar(guest.initials(), Some(id), ("share-people-guest", usize::from(id))).when(guest.state == GuestState::Lost, |d| d.opacity(tokens::fade::INACTIVE));
        row(format!("share-people-row-{id}"), avatar.into_any_element(), words, controls)
    }

    /// The invite: its link while there is one, and New invite when there is none to use.
    fn invite_row(&self, share: &Share, cx: &mut Context<Self>) -> AnyElement {
        let invite = share.invite.as_ref();
        let live = invite.is_some_and(Invite::is_live);
        let usable = invite.is_some_and(|i| i.is_live() && !i.taken);
        let why_not = why_no_invite(share);
        let first = if usable {
            Button::new("share-people-invite-copy", if self.copied.is_some() { "Copied" } else { "Copy" }, ButtonKind::Secondary)
                .compact()
                .disabled(self.calls.contains(COPY_LINK))
                .on_click(cx.listener(|this, _, _, cx| this.call(COPY_LINK, PeopleEvent::CopyLink, cx)))
        } else {
            let (session, agent) = (share.session.clone(), share.agent.clone());
            Button::new("share-people-invite-new", "New invite", ButtonKind::Secondary)
                .compact()
                .disabled(why_not.is_some())
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(PeopleEvent::Invite { session: session.clone(), agent: agent.clone() })))
        };
        let turn_off = invite.is_some().then(|| {
            Button::new("share-people-invite-off", "Turn off", ButtonKind::Secondary)
                .compact()
                .danger_ink()
                .disabled(!live || self.calls.contains(TURN_OFF_LINK))
                .on_click(cx.listener(|this, _, _, cx| this.call(TURN_OFF_LINK, PeopleEvent::TurnOffLink, cx)))
                .into_any_element()
        });
        let about = invite.map_or_else(|| format!("Up to {MAX_GUESTS} people can join."), |invite| invite_words(invite, self.now));
        let words = words("Invite", about).when_some(why_not.filter(|_| !usable), |d, why| d.child(line("share-people-invite-why".to_owned(), why.to_owned(), c("dim"))));
        row("share-people-invite".to_owned(), tile(Icon::Share), words, std::iter::once(first.into_any_element()).chain(turn_off).collect())
    }

    /// What guests see besides the conversation, the chat and each other.
    fn also_see_row(&self, share: &Share, cx: &mut Context<Self>) -> AnyElement {
        let switch = |call: &'static str, name: &'static str, on: bool, event: fn(bool) -> PeopleEvent| {
            let this = cx.weak_entity();
            let id = format!("share-people-{call}");
            let switch = ui::Switch::new(SharedString::from(id.clone()), on).label(name).disabled(self.calls.contains(call)).on_change(move |next, _, cx| {
                this.update(cx, |this, cx| this.call(call, event(next), cx)).ok();
            });
            part_switch(name, id, switch)
        };
        let documents = share.documents.map(|on| switch(DOCUMENTS, "Documents", on, PeopleEvent::ShowDocuments).into_any_element());
        let tasks = share.tasks.map(|on| with_tasks_tip("share-people-tasks-row", switch(TASKS, "Tasks", on, PeopleEvent::ShowTasks)).into_any_element());
        let diff = share.diff.map(|on| switch(DIFF, "Diff", on, PeopleEvent::ShowDiff).into_any_element());
        // Room for three lines, so the rows under it stay when the words change with a switch.
        let about = div().min_h(z(3.0 * ABOUT_LINE)).child(also_see_words(
            share.documents.map(|on| (share.documents_project.as_deref(), on)),
            share.tasks == Some(true),
            share.diff,
            share.documents_problem.as_deref(),
            share.diff_problem.as_deref(),
        ));
        row("share-people-also-see".to_owned(), tile(Icon::Folder), words("Guests also see", about), vec![part_switches(documents.into_iter().chain(tasks).chain(diff))])
    }

    /// One row for a diff file held back from guests: its path, why it is held, and the button that shows it.
    fn held_row(&mut self, n: usize, file: &HeldFile, cx: &mut Context<Self>) -> AnyElement {
        let key = (file.path.clone(), file.version.clone());
        // The daemon gives no version to a file it read no lines of (a binary key file, one past what it reads): a yes would have
        // nothing to cover, and `share.diff_show` refuses it.
        let no_lines = file.version.is_empty();
        let button = Button::new(SharedString::from(format!("share-people-held-show-{n}")), "Show to guests", ButtonKind::Secondary)
            .compact()
            .disabled(no_lines || self.held_shown.contains(&key))
            .when(no_lines, |button| button.tip(HELD_WITHOUT_LINES))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.held_shown.insert(key.clone()) {
                    return;
                }
                cx.emit(PeopleEvent::ShowHeld { path: key.0.clone(), version: key.1.clone() });
                let key = key.clone();
                this.release_later(cx, move |this| {
                    this.held_shown.remove(&key);
                });
            }));
        let path =
            div().debug_selector(move || format!("share-people-held-path-{n}")).text_size(z(tokens::text::FIELD)).text_color(c("foreground")).font_family(ui::mono()).child(revealed_name(&file.path));
        let words = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(z(TEXT_GAP))
            .child(path)
            .child(line(format!("share-people-held-why-{n}"), file.why.clone(), c("dim")))
            .when(no_lines, |words| words.child(line(format!("share-people-held-no-lines-{n}"), HELD_WITHOUT_LINES.to_owned(), c("dim"))));
        row(format!("share-people-held-{n}"), tile(Icon::Document), words, vec![button.into_any_element()])
    }

    fn hosted_body(&mut self, share: &Share, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let you = tile(Icon::User);
        let mut rows = vec![row("share-people-host-row".to_owned(), you, words("You", "Host"), Vec::new())];
        for guest in share.guests.iter().filter(|g| !g.state.is_gone()) {
            rows.push(self.guest_row(share, guest, window, cx));
        }
        rows.push(self.invite_row(share, cx));
        if share.documents.is_some() || share.tasks.is_some() || share.diff.is_some() {
            rows.push(self.also_see_row(share, cx));
        }
        for (n, file) in share.diff_held.iter().enumerate() {
            rows.push(self.held_row(n, file, cx));
        }
        rows.extend(self.commands_row(share, window, cx));
        let ends = share.ends_in(self.now).map(ends_in_words);
        let extend = ends.is_some().then(|| {
            Button::new("share-people-extend", "+1 hour", ButtonKind::Secondary)
                .compact()
                .disabled(self.calls.contains(EXTEND))
                .on_click(cx.listener(|this, _, _, cx| this.call(EXTEND, PeopleEvent::Extend, cx)))
                .into_any_element()
        });
        let stop = Button::new("share-people-stop", "Stop sharing", ButtonKind::Secondary).compact().danger_ink().on_click(cx.listener(|_, _, _, cx| cx.emit(PeopleEvent::Stop))).into_any_element();
        let ends = ends.map_or_else(|| "Runs until you stop it".to_owned(), |words| sentence(&words));
        vec![setting::card(rows).into_any_element(), footer(ends, extend.into_iter().chain([stop]).collect())]
    }

    fn joined_body(&self, view: &JoinedView, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let host = view.host_name();
        let own = shown_name(&view.name);
        let role = div().text_size(z(tokens::text::BODY)).text_color(c("muted")).child(view.role.unwrap_or(Role::Participant).label());
        let rows = vec![
            row("share-people-host-row".to_owned(), guest_avatar(view.host_initial(), None, ("share-people-host", 0)).into_any_element(), words(host.clone(), "Host"), Vec::new()),
            row(
                "share-people-own-row".to_owned(),
                guest_avatar(initials_of(&own), view.you, ("share-people-own", 0)).into_any_element(),
                words("You", own_role_words(view)),
                vec![role.into_any_element()],
            ),
        ];
        let over = view.ended_words(|at| ui::time::clock_ms(at as i64));
        let ends = match over {
            Some(words) => words,
            None if view.is_over() => "This share has ended".to_owned(),
            None => view.ends_in_words(ui::time::now().max(0) as u64 * 1000).map_or_else(|| format!("Runs until {host} stops it"), |words| sentence(&words)),
        };
        let leave =
            (!view.is_over()).then(|| Button::new("share-people-leave", "Leave", ButtonKind::Secondary).compact().on_click(cx.listener(|_, _, _, cx| cx.emit(PeopleEvent::Leave))).into_any_element());
        vec![setting::card(rows).into_any_element(), footer(ends, leave.into_iter().collect())]
    }
}

impl Render for PeopleView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.shown() {
            Some(Shown::Hosted(share)) => self.hosted_body(&share, window, cx),
            Some(Shown::Joined(view)) => self.joined_body(&view, cx),
            None => Vec::new(),
        };
        div()
            .id("share-people")
            .debug_selector(|| "share-people".into())
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p(z(PAD_X))
            .child(div().w_full().max_w(z(CONTENT)).mx_auto().flex().flex_col().gap(z(PAD_Y)).children(body))
    }
}

fn hosted(shares: &Shares, id: &str) -> Option<Share> {
    shares.get(id).cloned()
}

/// What an Editor's row says about answering the agent: only an Editor a person made answers, so one an agent or an unchecked caller made
/// says why it does not.
fn answer_words(share: &Share, guest: &Guest) -> Option<String> {
    let level = share.level?;
    if guest.role != Role::Editor || guest.state.is_gone() {
        return None;
    }
    if guest.answers {
        return Some("Answers the agent's questions and command approvals".to_owned());
    }
    if !level.editors_answer() {
        return Some("Answers nothing at Only me".to_owned());
    }
    let made_by_person = guest.role_by.as_ref().is_none_or(|by| by.kind == DeciderKind::Person);
    (!made_by_person).then(|| "Answers nothing: a person did not make this Editor. Pick Editor again to let them answer".to_owned())
}

/// A guest who is in or lost has a role the host can change; one who asks joins with the role of the invite and gets no list.
fn has_role_list(state: GuestState) -> bool {
    matches!(state, GuestState::Allowed | GuestState::Lost)
}

/// A name over what it means. Nothing here is cut: a narrow pane wraps it.
fn words(title: impl Into<SharedString>, about: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(z(TEXT_GAP))
        .child(div().text_size(z(tokens::text::FIELD)).text_color(c("foreground")).child(title.into()))
        .child(div().text_size(z(tokens::text::BODY)).line_height(z(ABOUT_LINE)).text_color(c("muted")).child(about))
}

/// The quiet line under a row's words. It keeps its height with nothing to say, so a row does not move when it gets something.
fn line(id: String, words: String, color: Hsla) -> impl IntoElement {
    let selector = id.clone();
    div().id(SharedString::from(id)).debug_selector(move || selector.clone()).min_h(z(ABOUT_LINE)).text_size(z(tokens::text::DETAIL)).line_height(z(ABOUT_LINE)).text_color(color).child(words)
}

fn row(id: String, tile: AnyElement, words: Div, controls: Vec<AnyElement>) -> AnyElement {
    let selector = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || selector.clone())
        .flex()
        .flex_wrap()
        .items_center()
        .gap(z(GAP))
        .w_full()
        .min_h(z(ROW_MIN))
        .px(z(PAD_X))
        .py(z(PAD_Y))
        .child(div().flex().items_center().gap(z(GAP)).flex_1().min_w(z(WORDS_MIN)).child(tile).child(words))
        .when(!controls.is_empty(), |d| d.child(div().flex().flex_none().items_center().gap(z(space::ROW)).ml_auto().children(controls)))
        .into_any_element()
}

fn footer(words: String, controls: Vec<AnyElement>) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(z(GAP))
        .child(div().id("share-people-ends").debug_selector(|| "share-people-ends".into()).flex_1().min_w(z(WORDS_MIN)).text_size(z(tokens::text::BODY)).text_color(c("muted")).child(words))
        .child(div().flex().flex_none().items_center().gap(z(space::ROW)).ml_auto().children(controls))
        .into_any_element()
}

/// A disc as big as a guest's, for a row that is no guest.
fn tile(icon: Icon) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(z(tokens::size::GUEST_TILE))
        .rounded_full()
        .bg(tokens::tint(c("foreground"), tokens::Tint::Fill))
        .child(ui::icon(icon, sidebar_icons::ROW_ICON, c("foreground")))
        .into_any_element()
}

fn sentence(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// How it stands with a guest now: why their last role change failed, the time a lost one has left, what they wait for, their path.
fn status_words(guest: &Guest, waiting: usize, lost_left: Option<Duration>, error: Option<&str>) -> String {
    if let Some(why) = error {
        return format!("Couldn't change the role: {why}");
    }
    match guest.state {
        GuestState::Requesting => guest.request_line(),
        GuestState::Lost => match lost_left {
            Some(left) => format!("Lost connection, {} left", countdown(left).unwrap_or_else(|| "0:00".to_owned())),
            None => "Lost connection".to_owned(),
        },
        _ if guest.typing => "Typing a message".to_owned(),
        _ => {
            let waiting = (waiting > 0).then(|| format!("{waiting} {} waiting", if waiting == 1 { "message" } else { "messages" }));
            let link = guest.path.map(|path| path.words()).into_iter().chain(waiting).collect::<Vec<_>>().join(", ");
            guest.approval_line().into_iter().chain((!link.is_empty()).then_some(link)).map(|part| sentence(&part)).collect::<Vec<_>>().join(". ")
        }
    }
}

/// What this guest may do, from what the host lets it send and never from the role's name.
fn own_role_words(view: &JoinedView) -> String {
    let (host, agent) = (view.host_name(), view.agent_name());
    let writes = if view.can_send() {
        format!("Your messages go straight to {agent}.")
    } else if view.can_propose() {
        format!("You suggest messages. {} approves each one.", sentence(&host))
    } else {
        "You read along.".to_owned()
    };
    if view.can_stop() { format!("{writes} You can stop {agent}.") } else { writes }
}

/// What guests read besides the conversation now. The project is named: it is all of its documents, not only this conversation's.
/// `documents` is the project and whether they are on, None without a project. `diff` is None from an older daemon, which says nothing of it.
pub fn also_see_words(documents: Option<(Option<&str>, bool)>, tasks: bool, diff: Option<bool>, problem: Option<&str>, diff_problem: Option<&str>) -> String {
    const TASKS: &str = "the tasks of this session";
    let project = |project: Option<&str>| project.map_or_else(|| "the project".to_owned(), |project| revealed_name(project.split_once("/drive/").map_or(project, |(_, name)| name)));
    // Git writes its errors on several lines: those breaks are its own and hide nothing.
    let reason = |why: &str| revealed_name(&why.split(['\n', '\r', '\t']).map(str::trim).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" "));
    let (problem, diff_problem) = (problem.map(reason), diff_problem.map(reason));
    let diff_words = match (diff, &diff_problem) {
        (Some(true), Some(why)) => format!(" They see no diff: {why}"),
        (Some(true), None) => " Guests can read the diff.".to_owned(),
        _ => String::new(),
    };
    let documents_words = match (documents, &problem) {
        (Some((_, true)), Some(problem)) if tasks => format!("Guests can read {TASKS}. They see no documents: {problem}"),
        (Some((_, true)), Some(problem)) => format!("On, but guests see no documents: {problem}"),
        (Some((of, true)), None) if tasks => format!("Guests can read all documents of {}, also new ones, and {TASKS}.", project(of)),
        (Some((of, true)), None) => format!("Guests can read all documents of {}, also new ones.", project(of)),
        _ if tasks => format!("Guests can read {TASKS}."),
        (Some((of, false)), _) => format!("Guests see no documents of {} and no tasks.", project(of)),
        (None, _) => "Guests see no tasks.".to_owned(),
    };
    documents_words + &diff_words
}

/// The switches of "Guests also see", one under the other, so the words beside them keep their room.
pub fn part_switches(switches: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    div().flex().flex_col().flex_none().items_end().gap(z(space::ROW)).children(switches).into_any_element()
}

pub fn part_switch(name: &'static str, selector: String, switch: ui::Switch) -> Div {
    div().flex().flex_none().items_center().gap(z(space::ROW)).text_size(z(tokens::text::BODY)).child(name).child(div().flex().flex_none().debug_selector(move || selector.clone()).child(switch))
}

/// What the window asks before guests get a held file: the title and the detail. The path is in the detail because a dialog's header keeps
/// its height, so a long path would run out of it.
pub fn show_held_question(path: &str) -> (&'static str, String) {
    let about = "It was held back because it looks like a key. Guests can read it once it shows, and they may keep a copy. A change to the file holds it back again.";
    ("Show this file to guests?", format!("{}\n\n{about}", revealed_name(path)))
}

/// Why a held file without lines cannot be shown to guests.
const HELD_WITHOUT_LINES: &str = "It has no lines to check, so it cannot be shown to guests";
/// A tooltip keeps the line breaks it is given and makes none of its own.
const TASKS_TIP: &str =
    "The tasks assigned to this session and everything under them.\nTexts and comments go over as written, earlier ones too.\nA task the session picks up later goes over by itself.";

pub fn with_tasks_tip(id: &'static str, control: Div) -> impl IntoElement {
    control.id(id).tooltip(ui::tip(TASKS_TIP))
}

/// Why no new invite can be made now.
fn why_no_invite(share: &Share) -> Option<&'static str> {
    if share.holding_a_place() >= MAX_GUESTS {
        Some("Four guests is the most at once.")
    } else if share.invite.is_none() && share.code.is_some() {
        Some("A code is waiting for a guest already.")
    } else {
        None
    }
}

/// How the link stands while it works, and why it is off when it is not.
fn invite_words(invite: &Invite, now: Instant) -> String {
    let role = invite.role.label();
    if invite.taken && invite.off.is_none() {
        return format!("{role} link, someone else holds its room; make a new one");
    }
    match invite.off {
        None => {
            let used = format!("{} of {} used", invite.used, invite.uses);
            match (invite.deadline, invite.left(now).filter(|left| !left.is_zero())) {
                (None, _) => format!("{role} link, {used}, lasts with the share"),
                (Some(_), Some(left)) => format!("{role} link, {used}, expires in {}", invite_left_words(left)),
                (Some(_), None) => format!("{role} link, expired"),
            }
        }
        Some(InviteOff::Expired) => format!("{role} link, expired"),
        Some(InviteOff::UsedUp) if invite.uses == 1 => format!("{role} link, used"),
        Some(InviteOff::UsedUp) => format!("{role} link, all {} used", invite.uses),
        Some(InviteOff::Off) => format!("{role} link, turned off"),
        Some(InviteOff::Denials) => format!("{role} link, off after {} denied or failed joins", invite.denials),
        Some(InviteOff::Unknown) => format!("{role} link, off"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div, px};
    use serde_json::{Value, json};

    use super::{ANSWER_WAIT, PeopleEvent, PeopleView, also_see_words, invite_words, own_role_words, show_held_question, status_words};
    use crate::daemon;
    use crate::sharing::JoinedView;
    use crate::sharing::commands::Level;
    use crate::sharing::state::{Guest, Invite, Role, Share};

    struct Host {
        view: Entity<PeopleView>,
        width: f32,
        asked: Vec<PeopleEvent>,
        _events: Subscription,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().h_full().w(px(self.width)).child(self.view.clone())
        }
    }

    fn open<'a>(cx: &'a mut TestAppContext, share: &str) -> (Entity<Host>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        cx.update(ktrlr_shell::init);
        let share = share.to_owned();
        let (host, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| PeopleView::new(share, window, cx));
            let events = cx.subscribe(&view, |this: &mut Host, _, event: &PeopleEvent, _| this.asked.push(event.clone()));
            Host { view, width: 640.0, asked: Vec::new(), _events: events }
        });
        draw(cx);
        (host, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn news(host: &Entity<Host>, cx: &mut VisualTestContext, share: Value) {
        daemon::apply_share_for_test(share);
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.follow(cx)));
        draw(cx);
    }

    fn hosted(id: &str, guests: Value) -> Value {
        json!({ "id": id, "machine": "local", "session": "s-1", "agent": "claude", "state": "live", "created_at": 1, "guests": guests })
    }

    fn guest(id: u8, state: &str) -> Value {
        json!({ "id": id, "name": format!("Guest {id}"), "state": state, "words": ["amber", "tiger"] })
    }

    fn drawn(cx: &mut VisualTestContext, selector: &str) -> bool {
        cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).is_some()
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        draw(cx);
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        draw(cx);
    }

    fn asked(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<PeopleEvent> {
        host.update(cx, |host, _| std::mem::take(&mut host.asked))
    }

    fn role_shown(host: &Entity<Host>, cx: &mut VisualTestContext, guest: u8) -> Option<String> {
        cx.read(|cx| host.read(cx).view.read(cx).selects.get(&guest).and_then(|(select, _)| select.read(cx).selected().map(|item| item.label.to_string())))
    }

    fn with_levels(id: &str, level: &str, extra: Value) -> Value {
        let mut raw = hosted(id, json!([guest(1, "allowed")]));
        raw.as_object_mut().unwrap().extend(json!({ "level": level, "levels": ["only_me", "editors", "skip"], "skip_mode": "Bypass permissions" }).as_object().unwrap().clone());
        raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        raw
    }

    #[gpui::test]
    fn the_commands_list_picks_a_level_and_a_failure_puts_the_daemons_back(cx: &mut TestAppContext) {
        daemon::apply_share_for_test(with_levels("sh-level", "editors", json!({})));
        let (host, cx) = open(cx, "local/sh-level");
        let view = cx.read(|cx| host.read(cx).view.clone());
        let shown = |cx: &mut VisualTestContext| cx.read(|cx| view.read(cx).level_select.as_ref().and_then(|(select, _)| select.read(cx).selected().map(|item| item.label.to_string())));
        assert_eq!(shown(cx).as_deref(), Some("Me and Editors"));
        click(cx, "share-people-level");
        click(cx, "share-people-level-label-2");
        assert_eq!(asked(&host, cx), [PeopleEvent::SetLevel(Level::Skip)], "Skip goes to the window, which asks first");
        assert_eq!(shown(cx).as_deref(), Some("Skip all permissions"), "the pick shows while the window asks");
        view.update(cx, |view, cx| view.level_failed(None, cx));
        draw(cx);
        assert_eq!(shown(cx).as_deref(), Some("Me and Editors"), "a cancel puts the daemon's level back");
        click(cx, "share-people-level");
        click(cx, "share-people-level-label-0");
        assert_eq!(asked(&host, cx), [PeopleEvent::SetLevel(Level::OnlyMe)]);
        view.update(cx, |view, cx| view.level_failed(Some("the share has ended"), cx));
        draw(cx);
        assert!(drawn(cx, "share-people-level-note"), "a failure says why on the row");
    }

    #[gpui::test]
    fn an_agent_still_in_its_skip_mode_shows_the_note_and_stop_and_a_pi_share_lists_two_levels(cx: &mut TestAppContext) {
        daemon::apply_share_for_test(with_levels("sh-stuck", "editors", json!({ "skip_state": "stuck", "level_note": "claude is still in Bypass permissions" })));
        let (host, cx) = open(cx, "local/sh-stuck");
        assert!(drawn(cx, "share-people-level-note"));
        click(cx, "share-people-stop-agent");
        assert_eq!(asked(&host, cx), [PeopleEvent::StopAgent { session: "s-1".into(), agent: "claude".into() }]);
        news(&host, cx, with_levels("sh-stuck", "editors", json!({})));
        assert!(!drawn(cx, "share-people-stop-agent"), "no Stop once the agent is back in its own mode");

        let mut pi = with_levels("sh-pi", "editors", json!({ "levels": ["only_me", "editors"] }));
        pi["agent"] = json!("pi");
        pi.as_object_mut().unwrap().remove("skip_mode");
        daemon::apply_share_for_test(pi);
        let (_, cx) = open(cx, "local/sh-pi");
        assert!(drawn(cx, "share-people-commands") && drawn(cx, "share-people-level"));
        click(cx, "share-people-level");
        assert!(drawn(cx, "share-people-level-label-1") && !drawn(cx, "share-people-level-label-2"), "pi lists Only me and Me and Editors, no Skip");
    }

    #[gpui::test]
    fn an_editor_row_says_whether_it_answers_the_agent(cx: &mut TestAppContext) {
        let editor = |answers: bool, by: &str| json!({ "id": 1, "name": "Alex", "state": "allowed", "role": "editor", "answers": answers, "role_by": { "kind": by, "name": "x" } });
        let share = |level: &str, guest: Value| {
            let mut raw = with_levels("sh-answers", level, json!({}));
            raw["guests"] = json!([guest]);
            raw
        };
        let line = |share: &Share, guest: &Guest| super::answer_words(share, guest);
        let read = |raw: Value| -> (Share, Guest) {
            let share: Share = serde_json::from_value(raw).unwrap();
            let guest = share.guests[0].clone();
            (share, guest)
        };
        let (s, g) = read(share("editors", editor(true, "person")));
        assert_eq!(line(&s, &g).as_deref(), Some("Answers the agent's questions and command approvals"));
        let (s, g) = read(share("editors", editor(false, "agent")));
        assert!(line(&s, &g).is_some_and(|words| words.contains("a person did not make")));
        let (s, g) = read(share("only_me", editor(false, "person")));
        assert_eq!(line(&s, &g).as_deref(), Some("Answers nothing at Only me"));
        daemon::apply_share_for_test(share("editors", editor(true, "person")));
        let (_, cx) = open(cx, "local/sh-answers");
        assert!(drawn(cx, "share-people-answers-1"));
    }

    #[gpui::test]
    fn each_guest_has_the_controls_of_their_state_and_one_who_is_gone_has_no_row(cx: &mut TestAppContext) {
        daemon::apply_share_for_test(hosted("sh-people", json!([guest(1, "allowed"), guest(2, "lost"), guest(3, "requesting"), guest(4, "left")])));
        let (host, cx) = open(cx, "local/sh-people");
        assert!(drawn(cx, "share-people-host-row"));
        for (id, role, answers) in [(1, true, false), (2, true, false), (3, false, true)] {
            assert_eq!((drawn(cx, &format!("share-people-role-{id}")), drawn(cx, &format!("share-people-remove-{id}"))), (role, role), "guest {id}");
            assert_eq!((drawn(cx, &format!("share-people-allow-{id}")), drawn(cx, &format!("share-people-deny-{id}"))), (answers, answers), "guest {id}");
        }
        assert!(!drawn(cx, "share-people-row-4"));

        click(cx, "share-people-allow-3");
        click(cx, "share-people-deny-3");
        assert_eq!(asked(&host, cx), [PeopleEvent::Answer { guest: 3, allow: true }], "a second click before the news is not a second answer");
        cx.executor().advance_clock(ANSWER_WAIT);
        click(cx, "share-people-deny-3");
        click(cx, "share-people-remove-1");
        click(cx, "share-people-stop");
        assert_eq!(asked(&host, cx), [PeopleEvent::Answer { guest: 3, allow: false }, PeopleEvent::Remove { guest: 1, name: "Guest 1".into() }, PeopleEvent::Stop]);
    }

    #[gpui::test]
    fn guests_also_see_has_a_switch_for_each_part_that_asks_once_and_says_why_nothing_shows(cx: &mut TestAppContext) {
        let share = |id: &str, documents: Value| {
            let mut share = hosted(id, json!([]));
            share["documents"] = documents;
            share["documents_project"] = json!("local/drive/acme/web");
            share
        };
        daemon::apply_share_for_test(share("sh-see", json!(true)));
        let (host, cx) = open(cx, "local/sh-see");
        click(cx, "share-people-documents");
        click(cx, "share-people-documents");
        assert_eq!(asked(&host, cx), [PeopleEvent::ShowDocuments(false)], "a second click before the news asks nothing");

        assert!(!drawn(cx, "share-people-tasks"), "an older daemon has no tasks to switch");
        assert!(!drawn(cx, "share-people-diff"), "an older daemon has no diff to switch");

        let mut chat = share("sh-chat", json!(null));
        chat["tasks"] = json!(false);
        chat["diff"] = json!(true);
        daemon::apply_share_for_test(chat);
        let (host, cx) = open(cx, "local/sh-chat");
        assert!(!drawn(cx, "share-people-documents"), "a chat without a project has only tasks");
        click(cx, "share-people-tasks");
        click(cx, "share-people-tasks");
        assert_eq!(asked(&host, cx), [PeopleEvent::ShowTasks(true)]);
        click(cx, "share-people-diff");
        click(cx, "share-people-diff");
        assert_eq!(asked(&host, cx), [PeopleEvent::ShowDiff(false)], "a second click before the news asks nothing");

        daemon::apply_share_for_test(share("sh-none", json!(null)));
        let (_, cx) = open(cx, "local/sh-none");
        assert!(!drawn(cx, "share-people-also-see"), "nothing to switch, no row");

        let web = |on| Some((Some("box/drive/acme/web"), on));
        for (documents, tasks, problem, words) in [
            (web(true), true, None, "Guests can read all documents of acme/web, also new ones, and the tasks of this session."),
            (web(true), false, None, "Guests can read all documents of acme/web, also new ones."),
            (web(true), true, Some("its folder is a link"), "Guests can read the tasks of this session. They see no documents: its folder is a link"),
            (web(true), false, Some("its folder is a link"), "On, but guests see no documents: its folder is a link"),
            (web(false), true, None, "Guests can read the tasks of this session."),
            (web(false), false, None, "Guests see no documents of acme/web and no tasks."),
            (None, false, None, "Guests see no tasks."),
        ] {
            assert_eq!(also_see_words(documents, tasks, None, problem, None), words, "an older daemon says nothing of the diff");
            assert_eq!(also_see_words(documents, tasks, Some(false), problem, None), words, "a diff that is off adds nothing");
            assert_eq!(also_see_words(documents, tasks, Some(true), problem, None), format!("{words} Guests can read the diff."));
            assert_eq!(also_see_words(documents, tasks, Some(true), problem, Some("no git here")), format!("{words} They see no diff: no git here"));
        }
    }

    #[gpui::test]
    fn a_held_diff_file_shows_its_reason_and_its_button_shows_it_to_guests_once(cx: &mut TestAppContext) {
        let mut share = hosted("sh-held", json!([]));
        share["diff"] = json!(true);
        share["diff_held"] = json!([{ "path": ".env", "why": "looks like a key", "version": "v1" }, { "path": "deploy.pem", "why": "looks like a key", "version": "v2" }]);
        daemon::apply_share_for_test(share);
        let (host, cx) = open(cx, "local/sh-held");
        assert!(drawn(cx, "share-people-held-why-0") && drawn(cx, "share-people-held-1"), "each held file has a row with its reason");
        click(cx, "share-people-held-show-1");
        click(cx, "share-people-held-show-1");
        assert_eq!(asked(&host, cx), [PeopleEvent::ShowHeld { path: "deploy.pem".to_owned(), version: "v2".to_owned() }], "a second click before the news asks nothing");

        news(&host, cx, hosted("sh-held", json!([])));
        assert!(!drawn(cx, "share-people-held-0"), "once shown, the file leaves the list");
    }

    #[gpui::test]
    fn a_held_files_path_marks_what_the_host_could_not_see(cx: &mut TestAppContext) {
        let raw = format!("{}\n.env", "a\u{202E}\u{200B}".repeat(30));
        let written = format!("{}\\u{{000A}}.env", "a\\u{202E}\\u{200B}".repeat(30));
        let mut share = hosted("sh-held-path", json!([]));
        share["diff_held"] = json!([{ "path": raw, "why": "looks like a key", "version": "v1" }, { "path": written, "why": "looks like a key", "version": "v2" }]);
        daemon::apply_share_for_test(share);
        let (host, cx) = open(cx, "local/sh-held-path");
        let height = |cx: &mut VisualTestContext, selector: &'static str| cx.debug_bounds(selector).expect("a held file shows its path").size.height;
        assert_eq!(height(cx, "share-people-held-path-0"), height(cx, "share-people-held-path-1"), "the path takes the room of its written-out form");
        click(cx, "share-people-held-show-0");
        assert_eq!(asked(&host, cx), [PeopleEvent::ShowHeld { path: raw, version: "v1".to_owned() }], "the daemon gets the path as it is");
        assert!(show_held_question("a\u{202E}b\n.env").1.starts_with("a\\u{202E}b\\u{000A}.env\n\nIt was held back"));
    }

    #[test]
    fn a_projects_name_and_a_problem_mark_what_the_host_could_not_see() {
        let words = also_see_words(Some((Some("local/drive/acme/w\u{202E}eb"), true)), false, Some(true), None, Some("no \u{200B}x\nhere"));
        assert_eq!(words, "Guests can read all documents of acme/w\\u{202E}eb, also new ones. They see no diff: no \\u{200B}x here");
    }

    #[test]
    fn a_git_error_of_several_lines_reads_as_words() {
        let why = "git: fatal: detected dubious ownership\nTo add an exception, call:\n\n\tgit config --global --add safe.directory /code/web";
        let words = also_see_words(None, false, Some(true), None, Some(why));
        assert!(!words.contains("\\u{"), "git's own line breaks and tabs are no hidden characters: {words}");
    }

    #[gpui::test]
    fn a_held_file_without_lines_says_so_and_its_button_asks_nothing(cx: &mut TestAppContext) {
        let mut share = hosted("sh-held-binary", json!([]));
        share["diff"] = json!(true);
        share["diff_held"] = json!([{ "path": "deploy.p12", "why": "looks like a key", "version": "" }, { "path": ".env", "why": "looks like a key", "version": "v1" }]);
        daemon::apply_share_for_test(share);
        let (host, cx) = open(cx, "local/sh-held-binary");
        assert!(drawn(cx, "share-people-held-no-lines-0") && drawn(cx, "share-people-held-show-0"), "the row says why, and its button stays in place");
        assert!(!drawn(cx, "share-people-held-no-lines-1"), "a file with lines says nothing more");
        click(cx, "share-people-held-show-0");
        assert_eq!(asked(&host, cx), [], "a yes for nothing would only fail");
        click(cx, "share-people-held-show-1");
        assert_eq!(asked(&host, cx), [PeopleEvent::ShowHeld { path: ".env".to_owned(), version: "v1".to_owned() }]);
    }

    #[gpui::test]
    fn a_role_pick_shows_until_the_daemon_answers_and_a_failure_says_why_on_the_row(cx: &mut TestAppContext) {
        daemon::apply_share_for_test(hosted("sh-pick-role", json!([guest(1, "allowed"), guest(2, "allowed")])));
        let (host, cx) = open(cx, "local/sh-pick-role");
        let view = cx.read(|cx| host.read(cx).view.clone());
        click(cx, "share-people-role-1");
        cx.simulate_keystrokes("up enter");
        draw(cx);
        assert_eq!(asked(&host, cx), [PeopleEvent::SetRole { guest: 1, role: Role::Viewer }]);
        view.update(cx, |view, cx| view.tick(Instant::now() + Duration::from_secs(60), cx));
        news(&host, cx, hosted("sh-pick-role", json!([guest(1, "allowed"), guest(2, "allowed")])));
        assert_eq!(role_shown(&host, cx, 1).as_deref(), Some("Viewer"), "other news keeps the pick while its call runs");

        view.update(cx, |view, cx| view.role_failed(1, "the share has ended", cx));
        draw(cx);
        assert_eq!(role_shown(&host, cx, 1).as_deref(), Some("Participant"), "a failed call puts the daemon's role back");
        assert!(cx.read(|cx| view.read(cx).errors.contains_key(&1)));

        click(cx, "share-people-role-1");
        let list = cx.debug_bounds("share-people-role-1-popover").expect("the list is open");
        cx.simulate_click(gpui::point(list.center().x, list.bottom() - px(16.0)), gpui::Modifiers::none());
        draw(cx);
        assert_eq!(asked(&host, cx), [PeopleEvent::SetRole { guest: 1, role: Role::Editor }], "a click picks the last row of the list");
        assert!(cx.read(|cx| view.read(cx).errors.is_empty()), "the next pick clears the reason");
        view.update(cx, |view, cx| view.forget_pick(1, cx));
        draw(cx);
        assert_eq!(role_shown(&host, cx, 1).as_deref(), Some("Participant"));

        let opened = view.update_in(cx, |view, window, cx| view.open_role_list(2, window, cx));
        draw(cx);
        assert!(opened.is_ok() && drawn(cx, "share-people-role-2-popover"));
        assert!(view.update_in(cx, |view, window, cx| view.open_role_list(9, window, cx)).is_err());

        news(&host, cx, hosted("sh-pick-role", json!([guest(2, "allowed")])));
        assert_eq!(role_shown(&host, cx, 1), None, "a guest who is gone loses their list");
    }

    #[gpui::test]
    fn a_narrow_pane_wraps_words_and_puts_the_buttons_under_them(cx: &mut TestAppContext) {
        let mut editor = guest(1, "allowed");
        editor["role"] = json!("editor");
        editor["approval_on"] = json!("approval on: codex is in Auto");
        daemon::apply_share_for_test(hosted("sh-narrow", json!([editor])));
        let (host, cx) = open(cx, "local/sh-narrow");
        let bounds = |cx: &mut VisualTestContext, id: &'static str| cx.debug_bounds(id).unwrap();
        let (row, role) = (bounds(cx, "share-people-row-1"), bounds(cx, "share-people-role-1"));
        assert!(role.top() < bounds(cx, "share-people-status-1").bottom(), "with room the controls sit beside the words");
        host.update(cx, |host, cx| {
            host.width = 300.0;
            cx.notify();
        });
        draw(cx);
        let (narrow, role, status) = (bounds(cx, "share-people-row-1"), bounds(cx, "share-people-role-1"), bounds(cx, "share-people-status-1"));
        assert!(role.top() >= status.bottom() && narrow.size.height > row.size.height, "without it they go under the words");
        assert!(narrow.right() <= px(300.0) && bounds(cx, "share-people-remove-1").right() <= narrow.right() && status.right() <= narrow.right(), "and nothing leaves the pane");
    }

    #[gpui::test]
    fn the_role_list_is_wider_than_its_button_has_room_for_every_role_and_stays_in_the_window(cx: &mut TestAppContext) {
        daemon::apply_share_for_test(hosted("sh-wide-list", json!([guest(1, "allowed")])));
        let (host, cx) = open(cx, "local/sh-wide-list");
        for width in [640.0, 300.0] {
            host.update(cx, |host, cx| {
                host.width = width;
                cx.notify();
            });
            cx.simulate_resize(gpui::size(px(width), px(700.0)));
            click(cx, "share-people-role-1");
            let list = cx.debug_bounds("share-people-role-1-popover").expect("the list is open");
            let button = cx.debug_bounds("share-people-role-1").unwrap();
            assert!(list.size.width >= px(super::ROLE_LIST) && list.size.width > button.size.width, "{width}: {list:?} {button:?}");
            assert!(list.left() >= px(0.0) && list.right() <= px(width), "{width}: the list stays in the window: {list:?}");
            for i in 0..3 {
                let label = cx.debug_bounds(Box::leak(format!("share-people-role-1-label-{i}").into_boxed_str())).unwrap();
                assert!(label.size.width >= px(120.0) && label.right() < list.right(), "{width}: a name has its room beside the check mark: {label:?}");
            }
            cx.simulate_keystrokes("escape");
            draw(cx);
        }
    }

    #[gpui::test]
    fn the_end_has_one_more_hour_only_when_the_share_ends_by_itself(cx: &mut TestAppContext) {
        let mut timed = hosted("sh-ends", json!([]));
        timed["ends_in_ms"] = json!(41 * 60_000 + 30_000);
        daemon::apply_share_for_test(timed);
        let (host, cx) = open(cx, "local/sh-ends");
        click(cx, "share-people-extend");
        click(cx, "share-people-extend");
        assert_eq!(asked(&host, cx), [PeopleEvent::Extend], "a second click before the news is not a second hour");
        news(&host, cx, hosted("sh-ends", json!([])));
        assert!(!drawn(cx, "share-people-extend") && drawn(cx, "share-people-stop"));
    }

    #[gpui::test]
    fn the_invite_copies_while_it_works_and_otherwise_asks_for_a_new_one_when_there_is_room(cx: &mut TestAppContext) {
        let with = |invite: Value, guests: Value| {
            let mut share = hosted("sh-inv", guests);
            share["invite"] = invite;
            share
        };
        let live = json!({ "role": "viewer", "uses": 4, "used": 2, "expires_in_ms": 1_260_000, "denials": 0 });
        daemon::apply_share_for_test(with(live.clone(), json!([guest(1, "allowed")])));
        let (host, cx) = open(cx, "local/sh-inv");
        let view = cx.read(|cx| host.read(cx).view.clone());
        click(cx, "share-people-invite-copy");
        click(cx, "share-people-invite-copy");
        assert_eq!(asked(&host, cx), [PeopleEvent::CopyLink], "the window reads the link; the pane never holds it");
        assert!(cx.read(|cx| view.read(cx).copied.is_none()), "Copied waits until the link is on the clipboard");
        view.update(cx, |view, cx| view.link_copied(cx));
        assert!(cx.read(|cx| view.read(cx).copied.is_some()));
        click(cx, "share-people-invite-off");
        assert_eq!(asked(&host, cx), [PeopleEvent::TurnOffLink]);

        let new = PeopleEvent::Invite { session: "s-1".into(), agent: "claude".into() };
        for change in [json!({ "off": "expired" }), json!({ "taken": true })] {
            let mut link = live.clone();
            link.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            news(&host, cx, with(link, json!([guest(1, "allowed")])));
            assert!(!drawn(cx, "share-people-invite-copy"), "nobody can join with it, so there is nothing to copy");
            click(cx, "share-people-invite-new");
            assert_eq!(asked(&host, cx), [new.clone()]);
        }
        news(&host, cx, with(Value::Null, json!([guest(1, "allowed"), guest(2, "allowed"), guest(3, "lost"), guest(4, "requesting")])));
        click(cx, "share-people-invite-new");
        assert!(asked(&host, cx).is_empty() && drawn(cx, "share-people-invite-why"), "four guests hold the four places, and the row says so");
        let mut coded = hosted("sh-inv", json!([guest(1, "allowed")]));
        coded["code"] = json!("4821-7730");
        news(&host, cx, coded);
        click(cx, "share-people-invite-new");
        assert!(asked(&host, cx).is_empty(), "a new invite would replace the code that is out");
        news(&host, cx, hosted("sh-inv", json!([guest(1, "allowed"), guest(2, "left")])));
        click(cx, "share-people-invite-new");
        assert_eq!(asked(&host, cx), [new]);
    }

    #[gpui::test]
    fn a_guest_reads_the_list_and_can_leave_until_the_share_is_over(cx: &mut TestAppContext) {
        let view = |state: &str| json!({ "id": "sj-people", "machine": "local", "state": state, "name": "Mia", "host": "Priya", "agent": "claude", "role": "viewer", "you": 2, "created_at": 1 });
        daemon::apply_joined_for_test("local", view("live"));
        let (host, cx) = open(cx, "local/sj-people");
        assert!(drawn(cx, "share-people-host-row") && drawn(cx, "share-people-own-row"));
        assert!(!drawn(cx, "share-people-stop") && !drawn(cx, "share-people-invite"), "nothing of the host's");
        click(cx, "share-people-leave");
        assert_eq!(asked(&host, cx), [PeopleEvent::Leave]);
        daemon::apply_joined_for_test("local", view("ended"));
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.follow(cx)));
        draw(cx);
        assert!(!drawn(cx, "share-people-leave") && drawn(cx, "share-people-ends"));
    }

    #[test]
    fn a_guests_status_says_the_most_pressing_thing() {
        let of = |raw: Value| serde_json::from_value::<Guest>(raw).unwrap();
        let mut raw = guest(1, "allowed");
        raw["path"] = json!({ "direct": true, "rtt_ms": 12 });
        assert_eq!(status_words(&of(raw.clone()), 2, None, None), "Direct, 12 ms, 2 messages waiting");
        raw["approval_on"] = json!("approval on: codex is in Auto");
        assert_eq!(status_words(&of(raw.clone()), 1, None, None), "Approval on: codex is in Auto. Direct, 12 ms, 1 message waiting");
        raw["typing"] = json!(true);
        assert_eq!(status_words(&of(raw.clone()), 1, None, None), "Typing a message");
        assert_eq!(status_words(&of(raw), 1, None, Some("no answer")), "Couldn't change the role: no answer");
        assert_eq!(status_words(&of(guest(1, "lost")), 0, Some(Duration::from_secs(90)), None), "Lost connection, 1:30 left");
        assert_eq!(status_words(&of(guest(1, "requesting")), 0, None, None), "Joins as Participant. Words: amber-tiger");
        assert_eq!(status_words(&of(guest(1, "allowed")), 0, None, None), "");
    }

    #[test]
    fn a_guests_own_words_follow_what_the_host_lets_them_send() {
        let of = |can: Value| own_role_words(&serde_json::from_value::<JoinedView>(json!({ "id": "sj-1", "host": "Priya", "agent": "claude", "role": "editor", "can": can })).unwrap());
        assert_eq!(of(json!(["send", "propose", "stop"])), "Your messages go straight to claude. You can stop claude.");
        assert_eq!(of(json!(["propose", "stop"])), "You suggest messages. Priya approves each one. You can stop claude.");
        assert_eq!(of(json!([])), "You read along.");
    }

    #[test]
    fn the_invite_says_its_role_uses_and_time_left_or_why_it_is_off() {
        let now = Instant::now();
        let words = |extra: Value| {
            let mut raw = json!({ "role": "viewer", "uses": 4, "used": 3, "expires_in_ms": 1_260_000, "denials": 5 });
            raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let mut invite: Invite = serde_json::from_value(raw).unwrap();
            invite.deadline = invite.expires_in_ms.map(|ms| now + Duration::from_millis(ms));
            invite_words(&invite, now)
        };
        for (extra, said) in [
            (json!({}), "Viewer link, 3 of 4 used, expires in 21:00"),
            (json!({ "expires_in_ms": null }), "Viewer link, 3 of 4 used, lasts with the share"),
            (json!({ "off": "expired" }), "Viewer link, expired"),
            (json!({ "off": "used_up" }), "Viewer link, all 4 used"),
            (json!({ "off": "used_up", "uses": 1, "used": 1 }), "Viewer link, used"),
            (json!({ "off": "off", "taken": true }), "Viewer link, turned off"),
            (json!({ "off": "denials" }), "Viewer link, off after 5 denied or failed joins"),
            (json!({ "taken": true }), "Viewer link, someone else holds its room; make a new one"),
        ] {
            assert_eq!(words(extra), said);
        }
    }
}
