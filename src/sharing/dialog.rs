//! The Share dialog: opened from a conversation's menu or the palette, it asks the opt-in first when the machine that hosts the
//! conversation has sharing off, then the form (when the share ends, whether guests read what came before), then shows the one-time
//! code. Every step goes through the `share.*` ops of the conversation's machine; the dialog holds no sharing logic of its own.
//! Esc cancels and Enter takes the primary action. After the code is made, Esc and Enter are Done: the share keeps waiting.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::*;
use serde_json::{Value, json};

use crate::new_session::Failure;
use crate::settings::{color as c, z};
use crate::sharing::state::{GuestState, Share, ShareState};
use crate::ui::form::error_band;
use crate::ui::{self, Button, ButtonKind, Dialog, Icon, tokens};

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
    /// The share as the app knows it now: guests who ask, a code used up or an end change it after `create` answered.
    fn current(&self, share: &str) -> Option<Share>;
}

pub struct DaemonBackend;

impl DaemonBackend {
    fn share_of(reply: &Value) -> Result<Share, Failure> {
        let mut view = reply.clone();
        crate::daemon::own_ids(&mut view);
        serde_json::from_value(view).map_err(|e| Failure { message: format!("The daemon's answer was not a share: {e}"), hint: String::new(), op_id: None })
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
    Code(Share),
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
    /// A call is on its way: the primary says so and takes no click.
    working: Option<&'static str>,
    failure: Option<Failure>,
    now_ms: u64,
    copied: Option<Copied>,
    focus: FocusHandle,
    _clock: Option<Task<()>>,
    _keys: Subscription,
}

impl EventEmitter<ShareDialogEvent> for ShareDialog {}

/// The machine a session id names: `box/s-1a2b` is box's, a bare id is this computer's.
pub fn machine_of_session(session: &str) -> &str {
    session.split_once('/').map_or("local", |(machine, _)| machine)
}

impl ShareDialog {
    pub fn new(backend: Arc<dyn Backend>, session: String, agent: String, subtitle: String, cx: &mut Context<Self>) -> Self {
        let machine = machine_of_session(&session).to_owned();
        let weak = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            let k = &event.keystroke;
            let handled = weak.update(cx, |this, cx| this.key(&k.key, &k.modifiers, cx)).unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
        let mut dialog = ShareDialog {
            backend,
            session,
            agent,
            machine,
            subtitle: subtitle.into(),
            step: Step::Checking,
            ends: Ends::default(),
            history: true,
            working: None,
            failure: None,
            now_ms: now_ms(),
            copied: None,
            focus: cx.focus_handle(),
            _clock: None,
            _keys: keys,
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
    fn key(&mut self, key: &str, modifiers: &Modifiers, cx: &mut Context<Self>) -> bool {
        if matches!(self.step, Step::Form) && self.working.is_none() && !modifiers.modified() && matches!(key, "left" | "right") {
            self.step_ends(key == "right");
            cx.notify();
            return true;
        }
        match ui::dialog::key_answer(key, modifiers, false) {
            Some(ui::dialog::Answer::Cancel) => {
                cx.emit(ShareDialogEvent::Close);
                true
            }
            Some(ui::dialog::Answer::Confirm) => {
                self.primary(cx);
                true
            }
            None => false,
        }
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
        let input = json!({ "session": self.session, "agent": self.agent, "ends": self.ends.wire(), "history": self.history });
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { backend.create(input) }).await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                match answer {
                    Ok(share) => {
                        this.now_ms = now_ms();
                        this.step = Step::Code(share);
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
                if this.update(cx, |this, cx| this.tick(now_ms(), cx)).is_err() {
                    break;
                }
            }
        }));
    }

    pub(crate) fn tick(&mut self, now_ms: u64, cx: &mut Context<Self>) {
        self.now_ms = now_ms;
        cx.notify();
    }

    fn copy(&mut self, what: Copied, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(what);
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
    pub(crate) fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn ends(&self) -> Ends {
        self.ends
    }

    #[cfg(test)]
    pub(crate) fn set_history(&mut self, on: bool) {
        self.history = on;
    }
}

/// `m:ss` for the time a code has left, or none once it has run out.
pub fn countdown(expires_at: u64, now_ms: u64) -> Option<String> {
    let left = expires_at.checked_sub(now_ms).filter(|ms| *ms > 0)?;
    let seconds = left.div_ceil(1000);
    Some(format!("{}:{:02}", seconds / 60, seconds % 60))
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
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
    format!(
        "Sharing is off on {place}. Turning it on lets ktrlr accept a connection from each guest you allow, only while a share is waiting or live. Nothing listens the rest of the time. Traffic is encrypted end to end. When a direct connection fails it goes through {relay}, which can't read it. You can turn sharing off again in Settings, Sharing.",
        place = place_words(machine),
        relay = relay_name(relay),
    )
}

/// What the line under the code says now.
fn code_line(share: &Share, now_ms: u64) -> String {
    if share.is_over() {
        return "This share ended.".to_owned();
    }
    match (&share.code, share.code_expires_at) {
        (Some(_), Some(at)) => match countdown(at, now_ms) {
            Some(left) => format!("Works once. Expires in {left} if nobody joins."),
            None => "The code expired.".to_owned(),
        },
        (Some(_), None) => "Works once.".to_owned(),
        (None, _) => "A guest used the code.".to_owned(),
    }
}

/// What the dialog says about the guests.
fn waiting_line(share: &Share) -> String {
    if share.is_over() {
        return String::new();
    }
    if let Some(asking) = share.guests.iter().find(|g| g.state == GuestState::Requesting) {
        return format!("{} is waiting for your answer.", if asking.name.is_empty() { "A guest" } else { &asking.name });
    }
    let names: Vec<&str> = share.allowed().map(|g| g.name.as_str()).collect();
    if !names.is_empty() {
        return format!("Shared with {}.", names.join(", "));
    }
    if share.state == ShareState::Pending && share.code.is_none() {
        return "Waiting for the guest to finish joining.".to_owned();
    }
    "Waiting for a guest. You will be asked before anyone gets in. You approve each message a guest writes.".to_owned()
}

impl Render for ShareDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        let weak = cx.entity().downgrade();
        let in_code = matches!(self.step, Step::Code(_));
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
        let band = self.failure.as_ref().map(|f| error_band(f.message.clone(), Some(f.hint.clone().into())));
        let busy = self.working.is_some();
        let (cancel, primary): (Button, Button) = if in_code {
            (
                Button::new("share-stop", "Stop sharing", ButtonKind::Secondary).disabled(busy).on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                Button::new("share-primary", self.primary_label(), ButtonKind::Primary).kbd("\u{21b5}").disabled(busy).on_click(cx.listener(|this, _, _, cx| this.primary(cx))),
            )
        } else {
            (
                Button::new("share-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(ShareDialogEvent::Close))),
                Button::new("share-primary", self.primary_label(), ButtonKind::Primary)
                    .kbd("\u{21b5}")
                    .disabled(busy || matches!(self.step, Step::Checking))
                    .on_click(cx.listener(|this, _, _, cx| this.primary(cx))),
            )
        };
        let dialog = body.into_iter().fold(Dialog::new("share-dialog-panel", "Share conversation", Icon::Share).subtitle(self.subtitle.clone()), Dialog::child);
        div().id("share-dialog").absolute().inset_0().track_focus(&self.focus).child(dialog.error(band).actions(cancel, primary).on_dismiss(move |_, cx| {
            weak.update(cx, |_, cx| cx.emit(ShareDialogEvent::Close)).ok();
        }))
    }
}

fn note(words: impl Into<SharedString>) -> AnyElement {
    div().text_size(z(tokens::text::FIELD)).line_height(z(tokens::text::FIELD * 1.45)).text_color(c("muted")).child(words.into()).into_any_element()
}

impl ShareDialog {
    fn form(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let agent = crate::programs::name(&self.agent);
        let intro = note(format!("Guests read this conversation and can suggest messages. Nothing a guest writes reaches {agent} until you approve it."));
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
            ui::Switch::new("share-history", history).label("Show earlier messages").on_change(move |next, _, cx| {
                this.update(cx, |this, cx| {
                    this.history = next;
                    cx.notify();
                })
                .ok();
            }),
        )
        .into_any_element()]);
        vec![intro, ui::form::form_field("Ends", false, ends).into_any_element(), earlier.into_any_element()]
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
            .py(z(18.0))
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
            .gap(z(8.0))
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
        vec![
            big.into_any_element(),
            div().id("share-code-line").debug_selector(|| "share-code-line".into()).text_size(z(tokens::text::BODY)).text_color(c("muted")).child(code_line(share, self.now_ms)).into_any_element(),
            buttons.into_any_element(),
            div().id("share-link").text_size(z(tokens::text::DETAIL)).font_family(ui::mono()).text_color(c("dim")).truncate().child(link).into_any_element(),
            div().id("share-waiting").debug_selector(|| "share-waiting".into()).text_size(z(tokens::text::BODY)).text_color(c("muted")).child(waiting_line(share)).into_any_element(),
        ]
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{Backend, Ends, Settings, Share, ShareDialog, ShareDialogEvent, Step, code_line, countdown, opt_in_words, relay_name, waiting_line};
    use crate::new_session::Failure;
    use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    fn share(state: &str, guests: Value) -> Share {
        serde_json::from_value(json!({
            "id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": state, "code": "4821-7730", "link": "https://cloud.ktrlr.app/j/4821-7730",
            "code_expires_at": 1_090_000u64, "history": true, "created_at": 1, "guests": guests,
        }))
        .unwrap()
    }

    fn failure(message: &str) -> Failure {
        Failure { message: message.into(), hint: String::new(), op_id: None }
    }

    struct Fake {
        /// Every call, as `op machine-or-id`.
        calls: Arc<Mutex<Vec<String>>>,
        created: Arc<Mutex<Vec<Value>>>,
        enabled: Arc<Mutex<bool>>,
        fail_create: Arc<Mutex<Option<Failure>>>,
    }

    impl Fake {
        fn new(enabled: bool) -> Fake {
            Fake { calls: Default::default(), created: Default::default(), enabled: Arc::new(Mutex::new(enabled)), fail_create: Default::default() }
        }
    }

    impl Backend for Fake {
        fn settings(&self, machine: &str) -> Result<Settings, Failure> {
            self.calls.lock().unwrap().push(format!("settings {machine}"));
            Ok(Settings { enabled: *self.enabled.lock().unwrap(), relay: "https://relay.ktrlr.app".into() })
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
        fn current(&self, _: &str) -> Option<Share> {
            None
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
        let (host, cx) = cx.add_window_view(|_, cx| {
            let dialog = cx.new(|cx| ShareDialog::new(Arc::new(backend), session, "claude".into(), "fix-login / claude".into(), cx));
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
    fn enter_makes_the_code_with_the_choices_and_the_dialog_shows_it_large_with_its_countdown(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let created = fake.created.clone();
        let (host, cx) = open(cx, fake, "s-1");
        assert_eq!(host.read_with(cx, |host, cx| host.dialog.read(cx).ends()), Ends::OneHour, "1 hour is the default");
        cx.simulate_keystrokes("right");
        dialog(&host, cx).update(cx, |dialog, _| dialog.set_history(false));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();

        assert_eq!(*created.lock().unwrap(), [json!({ "session": "s-1", "agent": "claude", "ends": "4h", "history": false })]);
        let Step::Code(made) = step(&host, cx) else { panic!("the code shows after create") };
        assert_eq!(made.qualified_id(), "local/sh-1");
        assert!(cx.debug_bounds("share-code").is_some(), "the code is drawn");
        dialog(&host, cx).update(cx, |dialog, cx| dialog.tick(1_000_000, cx));
        assert!(cx.debug_bounds("share-code-line").is_some());
        assert_eq!(code_line(&made, 1_000_000), "Works once. Expires in 1:30 if nobody joins.");
        assert_eq!(code_line(&made, 1_030_000), "Works once. Expires in 1:00 if nobody joins.");
        assert!(events(&host, cx).is_empty());

        cx.simulate_keystrokes("enter");
        assert_eq!(events(&host, cx), [ShareDialogEvent::Close], "Enter is Done once the code shows: the share keeps waiting");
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
    fn stop_sharing_ends_the_share_by_its_machine_qualified_id(cx: &mut TestAppContext) {
        let fake = Fake::new(true);
        let calls = fake.calls.clone();
        let (host, cx) = open(cx, fake, "s-1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        dialog(&host, cx).update(cx, |dialog, cx| dialog.stop(cx));
        cx.run_until_parked();
        assert_eq!(calls.lock().unwrap().last().map(String::as_str), Some("stop local/sh-1"));
        assert_eq!(events(&host, cx), [ShareDialogEvent::Stopped("local/sh-1".into())]);
    }

    #[test]
    fn the_countdown_reads_minutes_and_seconds_and_ends_at_zero() {
        assert_eq!(countdown(1_090_000, 1_000_000).as_deref(), Some("1:30"));
        assert_eq!(countdown(1_005_001, 1_000_000).as_deref(), Some("0:06"), "a part of a second counts up");
        assert_eq!(countdown(1_000_000, 1_000_000), None);
        assert_eq!(countdown(999_000, 1_000_000), None);
        assert_eq!(code_line(&share("pending", json!([])), 2_000_000), "The code expired.");
    }

    #[test]
    fn the_opt_in_names_the_machine_and_the_relay_host() {
        assert_eq!(relay_name("https://relay.ktrlr.app/path?x=1"), "relay.ktrlr.app");
        assert!(opt_in_words("local", "https://relay.ktrlr.app").starts_with("Sharing is off on this computer."));
        assert!(opt_in_words("box", "https://relay.ktrlr.app").starts_with("Sharing is off on box."));
        assert!(opt_in_words("box", "https://relay.ktrlr.app").contains("goes through relay.ktrlr.app, which can't read it"));
    }

    #[test]
    fn the_line_under_the_code_follows_the_guests() {
        assert!(waiting_line(&share("pending", json!([]))).starts_with("Waiting for a guest."));
        let asking = share("pending", json!([{ "id": 1, "name": "Mia", "state": "requesting", "words": ["amber", "tiger"] }]));
        assert_eq!(waiting_line(&asking), "Mia is waiting for your answer.");
        let in_now = share("live", json!([{ "id": 1, "name": "Mia", "state": "allowed", "words": ["amber", "tiger"] }]));
        assert_eq!(waiting_line(&in_now), "Shared with Mia.");
        assert_eq!(waiting_line(&share("ended", json!([]))), "");
    }
}
