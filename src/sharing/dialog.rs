//! The Share dialog: opened from a conversation's menu or the palette, it asks the opt-in first when the machine that hosts the
//! conversation has sharing off, then the form (when the share ends, whether guests read what came before), then shows the one-time
//! code. Every step goes through the `share.*` ops of the conversation's machine; the dialog holds no sharing logic of its own.
//! Esc cancels and Enter takes the primary action. After the code is made, Esc and Enter are Done: the share keeps waiting. Stop sharing
//! asks first, on its own card in the same dialog, so its keys never meet another dialog's.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::*;
use serde_json::{Value, json};

use crate::conversation_view::space;
use crate::new_session::Failure;
use crate::settings::{color as c, z};
use crate::sharing::state::{CodeOff, Guest, GuestState, MAX_GUESTS, Role, Share, ShareState};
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
    /// `share.invite` by qualified id: the share with its new code, for a guest who joins with `role`.
    fn invite(&self, share: &str, role: Role) -> Result<Share, Failure>;
    /// The share as the app knows it now: guests who ask, a code used up or an end change it after `create` answered.
    fn current(&self, share: &str) -> Option<Share>;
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

    fn invite(&self, share: &str, role: Role) -> Result<Share, Failure> {
        let mut input = json!({ "share": share });
        if role != Role::Participant {
            input["role"] = json!(role.word());
        }
        let reply = crate::daemon::call("share.invite", input)?;
        Self::share_of(&reply)
    }

    fn current(&self, share: &str) -> Option<Share> {
        crate::daemon::with_shares(|shares| shares.get(share).cloned())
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
            Ends::OneHour => "1 hour",
            Ends::FourHours => "4 hours",
            Ends::Manual => "When I stop it",
        }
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
    /// The share is made and shows its code.
    Code(Box<Share>),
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
    ends: Ends,
    history: bool,
    /// What the guest who uses the code may do. The code step's New code asks for the same role.
    role: Entity<Select>,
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
        let role = cx.new(|cx| Select::new("share-role", window, cx));
        role.update(cx, |select, cx| {
            let items: Vec<SelectItem> = Role::PICKABLE.into_iter().map(|role| SelectItem::new(role.word(), role.label()).detail(role.detail())).collect();
            select.set_selected(items.iter().find(|item| item.value == Role::default().word()).cloned(), cx);
            select.set_items(items, cx);
        });
        let subscriptions = vec![
            keys,
            cx.observe(&role, |_, _, cx| cx.notify()),
            // The pick leaves the keyboard on the dialog, so the next Enter makes the code and does not open the list again.
            cx.subscribe_in(&role, window, |this, _, SelectEvent::Change(_), window, cx| {
                this.focus.focus(window, cx);
                cx.notify();
            }),
        ];
        let mut dialog = ShareDialog {
            backend,
            session,
            agent,
            machine,
            subtitle: subtitle.into(),
            step: Step::Checking,
            ends: Ends::default(),
            history: true,
            role,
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
                    Ok(Settings { enabled: true, .. }) => this.step = Step::Form,
                    Ok(Settings { relay, .. }) => this.step = Step::OptIn { relay },
                    Err(failure) => {
                        this.failure = Some(failure);
                        this.step = Step::Form;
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
        if matches!(self.step, Step::Form) && self.working.is_none() && self.role.update(cx, |select, cx| select.handle_key(keystroke, window, cx)) {
            return true;
        }
        if matches!(self.step, Step::Form) && self.working.is_none() && !modifiers.modified() && matches!(key, "left" | "right") {
            self.step_ends(key == "right");
            cx.notify();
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
    /// or ending, and the person would not see how that ended. On the stop question they go back to the code.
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

    fn step_ends(&mut self, forward: bool) {
        let at = Ends::ALL.iter().position(|e| *e == self.ends).unwrap_or(0);
        let next = if forward { (at + 1).min(Ends::ALL.len() - 1) } else { at.saturating_sub(1) };
        self.ends = Ends::ALL[next];
    }

    /// What Enter and the primary button do at this step.
    fn primary(&mut self, cx: &mut Context<Self>) {
        if self.working.is_some() {
            return;
        }
        match self.step {
            Step::Checking => {}
            Step::OptIn { .. } => self.turn_on(cx),
            Step::Form => self.create(cx),
            Step::Code(_) if self.confirming_stop => self.stop(cx),
            Step::Code(_) => cx.emit(ShareDialogEvent::Close),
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
                    Ok(()) => this.step = Step::Form,
                    Err(failure) => this.failure = Some(failure),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn create(&mut self, cx: &mut Context<Self>) {
        if self.working.is_some() || !matches!(self.step, Step::Form) {
            return;
        }
        self.working = Some("Creating...");
        self.failure = None;
        let mut input = json!({ "session": self.session, "agent": self.agent, "ends": self.ends.wire(), "history": self.history });
        let role = self.picked_role(cx);
        if role != Role::Participant {
            input["role"] = json!(role.word());
        }
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { backend.create(input) }).await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                match answer {
                    Ok(share) => {
                        this.now = Instant::now();
                        this.step = Step::Code(Box::new(share));
                        this.start_clock(cx);
                    }
                    Err(failure) => this.failure = Some(failure),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The role the host picked for the next guest.
    fn picked_role(&self, cx: &App) -> Role {
        self.role.read(cx).selected().and_then(|item| Role::from_word(&item.value)).unwrap_or_default()
    }

    fn ask_to_stop(&mut self, cx: &mut Context<Self>) {
        if self.working.is_none() && matches!(self.step, Step::Code(_)) {
            self.confirming_stop = true;
            cx.notify();
        }
    }

    /// `share.allow` or `share.deny` for a guest who asks. The guest's new state comes back as `share.changed`.
    fn answer(&mut self, guest: u8, allow: bool, cx: &mut Context<Self>) {
        let Step::Code(share) = &self.step else { return };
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

    /// `share.invite` for a share with no code: a wrong guess, a code that ran out or one a guest used turned it off.
    fn new_code(&mut self, cx: &mut Context<Self>) {
        let Step::Code(share) = &self.step else { return };
        if self.working.is_some() {
            return;
        }
        self.working = Some("Making a new code...");
        self.failure = None;
        let (backend, id, role) = (self.backend.clone(), share.qualified_id(), self.picked_role(cx));
        cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { backend.invite(&id, role) }).await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                match answer {
                    Ok(share) => {
                        this.now = Instant::now();
                        this.step = Step::Code(Box::new(share));
                        this.start_clock(cx);
                    }
                    Err(failure) => this.failure = Some(failure),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let Step::Code(share) = &self.step else { return };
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
            Step::Checking => "Create code".into(),
            Step::OptIn { .. } => "Turn on sharing".into(),
            Step::Form => "Create code".into(),
            Step::Code(_) => "Done".into(),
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

    #[cfg(test)]
    pub(crate) fn ends(&self) -> Ends {
        self.ends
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
            Some(CodeOff::Expired) => "Nobody used the code in time, so it is off. Make a new code to invite a guest.".to_owned(),
            Some(CodeOff::Failed | CodeOff::Unknown) => "The code stopped working before anyone got in. Make a new code and send it again.".to_owned(),
            None => "A guest used the code.".to_owned(),
        },
    }
}

/// What the dialog says when a wrong guess turned the code off (the design's E3).
const WRONG_CODE: &str = "Someone tried this code with the wrong words, so it is off. Nobody got in. Make a new code and send it again.";

const FORM_INTRO: &str = "You allow each guest before they get in.";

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
    if share.state == ShareState::Pending && share.code.is_none() && share.code_off.is_none() {
        return "Waiting for the guest to finish joining.".to_owned();
    }
    "Waiting for a guest. You allow each guest before they get in.".to_owned()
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
        if self.confirming_stop && matches!(self.step, Step::Code(_)) {
            return div().id("share-dialog").absolute().inset_0().track_focus(&self.focus).child(
                Dialog::new("share-stop-panel", "Stop sharing?", Icon::Ban)
                    .subtitle(self.subtitle.clone())
                    .child(note("This ends the share now. Guests who are in lose access, and the code stops working."))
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
            Step::Code(made) => Some(self.shown_share(made)),
            _ => None,
        };
        let body: Vec<AnyElement> = match (&self.step, &shown) {
            (Step::Checking, _) => vec![note("Checking whether sharing is on...")],
            (Step::OptIn { relay }, _) => vec![note(opt_in_words(&self.machine, relay))],
            (Step::Form, _) => self.form(cx),
            (Step::Code(_), Some(share)) => self.code_body(share, cx),
            _ => Vec::new(),
        };
        let primary = Button::new("share-primary", self.primary_label(), ButtonKind::Primary)
            .kbd("\u{21b5}")
            .disabled(busy || matches!(self.step, Step::Checking))
            .on_click(cx.listener(|this, _, _, cx| this.primary(cx)));
        let dialog = body.into_iter().fold(Dialog::new("share-dialog-panel", "Share conversation", Icon::Share).subtitle(self.subtitle.clone()), Dialog::child).error(band);
        let dialog = if matches!(self.step, Step::Code(_)) {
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
        let intro = note(FORM_INTRO);
        let mut ends = ui::segmented();
        for choice in Ends::ALL {
            ends = ends.child(ui::segment(("share-ends", choice as usize), choice.label(), None, self.ends == choice).on_click(cx.listener(move |this, _, _, cx| {
                this.ends = choice;
                cx.notify();
            })));
        }
        let history = self.history;
        let this = cx.entity().downgrade();
        let earlier = ui::setting::card([ui::setting::row(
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
        .into_any_element()]);
        let role = div().flex().flex_col().gap(z(space::TIGHT)).child(self.role.clone()).child(note(self.picked_role(cx).detail()));
        vec![ui::form::form_field("Role", false, role).into_any_element(), ui::form::form_field("Ends", false, ends).into_any_element(), earlier.into_any_element(), intro]
    }

    fn code_body(&self, share: &Share, cx: &mut Context<Self>) -> Vec<AnyElement> {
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
        if !share.is_over() {
            let busy = self.working.is_some();
            let full = share.holding_a_place() >= MAX_GUESTS;
            let new_code = share.code.is_none().then(|| {
                let button = Button::new("share-new-code", "New code", ButtonKind::Primary).compact().disabled(busy || full).on_click(cx.listener(|this, _, _, cx| this.new_code(cx)));
                if full { button.tip("Four guests is the most at once") } else { button }
            });
            body.push(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(Button::new("share-stop", "Stop sharing", ButtonKind::Secondary).compact().danger_ink().disabled(busy).on_click(cx.listener(|this, _, _, cx| this.ask_to_stop(cx))))
                    .children(new_code)
                    .into_any_element(),
            );
        }
        body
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
                .child(guest.words_line()),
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
    use super::{Backend, CodeOff, Ends, FORM_INTRO, Role, Settings, Share, ShareDialog, ShareDialogEvent, Step, WRONG_CODE, code_line, countdown, opt_in_words, relay_name, waiting_line};
    use crate::new_session::Failure;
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
        fail_create: Arc<Mutex<Option<Failure>>>,
        /// What the app knows of the share after `create` answered.
        known: Arc<Mutex<Option<Share>>>,
        /// What `invite` answers.
        invited: Arc<Mutex<Option<Share>>>,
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
                invited: Default::default(),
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
            self.fail_create.lock().unwrap().clone().map_or(Ok(share("pending", json!([]))), Err)
        }
        fn stop(&self, share: &str) -> Result<(), Failure> {
            self.calls.lock().unwrap().push(format!("stop {share}"));
            Ok(())
        }
        fn answer(&self, share: &str, guest: u8, allow: bool) -> Result<(), Failure> {
            self.calls.lock().unwrap().push(format!("{} {share} {guest}", if allow { "allow" } else { "deny" }));
            Ok(())
        }
        fn invite(&self, id: &str, role: Role) -> Result<Share, Failure> {
            self.calls.lock().unwrap().push(if role == Role::Participant { format!("invite {id}") } else { format!("invite {id} {}", role.word()) });
            Ok(self.invited.lock().unwrap().clone().unwrap_or_else(|| share("pending", json!([]))))
        }
        fn current(&self, _: &str) -> Option<Share> {
            self.known.lock().unwrap().clone()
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
        assert_eq!(*calls.lock().unwrap(), ["settings local"], "cancelling the form makes no code");
    }

    #[gpui::test]
    fn escape_and_the_scrim_do_nothing_while_a_call_is_on_its_way(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let created = fake.created.clone();
        let (host, cx) = open(cx, fake, "s-1");
        dialog(&host, cx).update(cx, |dialog, cx| dialog.create(cx));
        cx.simulate_keystrokes("escape");
        assert!(events(&host, cx).is_empty(), "Esc while Create is in flight does not close the dialog");
        assert!(matches!(step(&host, cx), Step::Code(_)), "the create finished and its code shows");
        assert_eq!(created.lock().unwrap().len(), 1);

        dialog(&host, cx).update(cx, |dialog, _| dialog.set_working(Some("Stopping...")));
        dialog(&host, cx).update(cx, |dialog, cx| dialog.dismiss(cx));
        assert!(events(&host, cx).is_empty(), "the scrim, the X and Cancel go through dismiss, which waits for the call");
        dialog(&host, cx).update(cx, |dialog, _| dialog.set_working(None));
        dialog(&host, cx).update(cx, |dialog, cx| dialog.dismiss(cx));
        assert_eq!(events(&host, cx), [ShareDialogEvent::Close], "and closes it once nothing is on its way");
    }

    #[gpui::test]
    fn enter_makes_the_code_with_the_choices_and_the_dialog_shows_it_large_with_its_countdown(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let created = fake.created.clone();
        let (host, cx) = open(cx, fake, "s-1");
        assert_eq!(host.read_with(cx, |host, cx| host.dialog.read(cx).ends()), Ends::OneHour, "1 hour is the default");
        cx.simulate_keystrokes("right");
        click(cx, "share-history");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();

        assert_eq!(*created.lock().unwrap(), [json!({ "session": "s-1", "agent": "claude", "ends": "4h", "history": false })], "the switch the person flipped is what is sent");
        let Step::Code(made) = step(&host, cx) else { panic!("the code shows after create") };
        assert_eq!(made.qualified_id(), "local/sh-1");
        draw(cx);
        assert!(cx.debug_bounds("share-code").is_some(), "the code is drawn");
        let start = issued(&made);
        dialog(&host, cx).update(cx, |dialog, cx| dialog.tick(start, cx));
        assert!(cx.debug_bounds("share-code-line").is_some());
        assert_eq!(code_line(&made, start), "Works once. Expires in 1:30 if nobody joins.");
        assert_eq!(code_line(&made, start + Duration::from_secs(30)), "Works once. Expires in 1:00 if nobody joins.");
        assert!(events(&host, cx).is_empty());

        cx.simulate_keystrokes("enter");
        assert_eq!(events(&host, cx), [ShareDialogEvent::Close], "Enter is Done once the code shows: the share keeps waiting");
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
            [json!({ "session": "s-1", "agent": "claude", "ends": "1h", "history": true, "role": "viewer" })],
            "a pick leaves the keyboard on the dialog, so Enter makes the code"
        );
    }

    #[gpui::test]
    fn a_participant_create_sends_no_role_and_new_code_asks_for_the_role_picked(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let (calls, known, created) = (fake.calls.clone(), fake.known.clone(), fake.created.clone());
        let (host, cx) = open(cx, fake, "s-1");
        click(cx, "share-role");
        cx.simulate_keystrokes("up enter");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(created.lock().unwrap()[0]["role"], "viewer");
        *known.lock().unwrap() = Some(without_code(None, json!([])));
        draw(cx);
        click(cx, "share-new-code");
        assert_eq!(calls.lock().unwrap().last().map(String::as_str), Some("invite local/sh-1 viewer"));
        assert!(matches!(step(&host, cx), Step::Code(_)));
    }

    #[gpui::test]
    fn a_failed_create_shows_in_the_dialog_and_keeps_it_open_for_another_try(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        *fake.fail_create.lock().unwrap() = Some(failure("The code server did not answer."));
        let (created, fail) = (fake.created.clone(), fake.fail_create.clone());
        let (host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(step(&host, cx), Step::Form, "no code: still the form");
        let message = host.read_with(cx, |host, cx| host.dialog.read(cx).failure().map(|f| f.message.clone()));
        assert_eq!(message.as_deref(), Some("The code server did not answer."));
        assert!(events(&host, cx).is_empty(), "the dialog stays open");

        *fail.lock().unwrap() = None;
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(matches!(step(&host, cx), Step::Code(_)));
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
        assert!(cx.debug_bounds("share-cancel").is_none(), "no Cancel once the code shows: Done is the dismissing action and the primary");
        assert!(stop.bottom() <= done.top(), "Stop sharing is in the body, not the footer: {stop:?} {done:?}");

        click(cx, "share-stop");
        assert!(host.read_with(cx, |host, cx| host.dialog.read(cx).confirming_stop()), "Stop sharing asks first");
        assert!(calls.lock().unwrap().iter().all(|call| !call.starts_with("stop")), "the click ended nothing");
        draw(cx);
        assert!(cx.debug_bounds("share-stop-panel").is_some(), "the question is a narrow confirm card");
        assert!(cx.debug_bounds("share-stop-confirm").is_some() && cx.debug_bounds("share-stop-cancel").is_some());

        cx.simulate_keystrokes("escape");
        assert!(!host.read_with(cx, |host, cx| host.dialog.read(cx).confirming_stop()), "Esc answers no and goes back to the code");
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
        assert_eq!((guest.shown_name().as_str(), guest.words_line().as_str()), ("Mia", "Connected with the code. Words: amber-tiger"));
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
        assert_eq!(FORM_INTRO, "You allow each guest before they get in.");
        let waiting = waiting_line(&share("pending", json!([])));
        assert_eq!(waiting, "Waiting for a guest. You allow each guest before they get in.");
        for words in [FORM_INTRO, waiting.as_str()] {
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
        assert_eq!(WRONG_CODE, "Someone tried this code with the wrong words, so it is off. Nobody got in. Make a new code and send it again.");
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
    fn a_share_without_a_code_offers_new_code_which_asks_the_daemon_for_another_and_shows_it(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let (calls, known) = (fake.calls.clone(), fake.known.clone());
        let (host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("share-new-code").is_none(), "a code is out: nothing to make");

        *known.lock().unwrap() = Some(without_code(Some(CodeOff::WrongCode), json!([])));
        draw(cx);
        assert!(cx.debug_bounds("share-new-code").is_some() && cx.debug_bounds("share-stop").is_some(), "the wrong guess shows New code beside Stop sharing");
        assert!(cx.debug_bounds("share-copy-code").is_some(), "and the copy buttons stay in place, faded");
        click(cx, "share-new-code");
        assert_eq!(calls.lock().unwrap().last().map(String::as_str), Some("invite local/sh-1"), "New code is share.invite by the share's machine-qualified id");
        let Step::Code(made) = step(&host, cx) else { panic!("the dialog stays on the share") };
        assert!(made.code.is_some(), "the share it answered has the new code");
        *known.lock().unwrap() = None;
        draw(cx);
        assert!(cx.debug_bounds("share-new-code").is_none(), "with a code out the button goes");
        assert!(events(&host, cx).is_empty());
    }

    #[gpui::test]
    fn new_code_is_offered_when_a_guest_used_the_code_and_fades_at_four_guests(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let (calls, known) = (fake.calls.clone(), fake.known.clone());
        let (_host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        *known.lock().unwrap() = Some(without_code(None, json!([{ "id": 1, "name": "Mia", "state": "allowed", "words": ["a", "b"] }])));
        draw(cx);
        assert!(cx.debug_bounds("share-new-code").is_some(), "the code was used and no code is out: offer another");

        let four: Vec<Value> = (1..=4).map(|id| json!({ "id": id, "name": format!("Guest {id}"), "state": "allowed", "words": ["a", "b"] })).collect();
        *known.lock().unwrap() = Some(without_code(None, Value::Array(four)));
        let before = calls.lock().unwrap().len();
        click(cx, "share-new-code");
        assert!(cx.debug_bounds("share-new-code").is_some(), "the button stays, faded");
        assert_eq!(calls.lock().unwrap().len(), before, "four guests hold every place: no call");
    }
}
