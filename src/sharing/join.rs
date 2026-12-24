//! The Join dialog: a code, the name the host sees and, when more than one machine is linked, the machine that holds the link. Join
//! calls `share.join`, then the dialog follows the joined share in place: it checks the code, waits for the host to let the guest in
//! (showing that it is connected), and closes into the guest tab once the share is live. A failure shows in the error band and keeps what
//! was typed. Esc and Cancel leave a share that is still pairing or waiting. Every step goes through the `share.*` ops of the
//! machine that joins; the dialog holds no sharing logic of its own.

use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::InputState;
use serde_json::{Value, json};

use crate::new_session::Failure;
use crate::settings::{color as c, z};
use crate::sharing::joined::{JoinedState, JoinedView};
use crate::sharing::state::{clean_message, clean_text, masked_link};
use crate::ui::form::{error_band, form_field, text_field};
use crate::ui::{self, Button, ButtonKind, Dialog, Icon, Select, SelectEvent, sidebar_icons, tokens};

const LOCAL: &str = "local";
const LINK_PREFIX: &str = "ktrlr://join#";

/// The code a `ktrlr://join#<code>` link carries, or none for any other link. The code is the link's secret: callers keep it out of logs.
pub fn code_from_link(url: &str) -> Option<String> {
    let code = url.strip_prefix(LINK_PREFIX)?.trim();
    (!code.is_empty() && code.chars().all(|c| !c.is_control())).then(|| code.to_owned())
}

/// Where the dialog's answers come from. Every call blocks, so the dialog runs them on the background executor. Tests supply their own.
pub trait Backend: Send + Sync + 'static {
    /// The name `share.settings` of the machine holds for a guest, empty when it has none.
    fn name(&self, machine: &str) -> Result<String, Failure>;
    /// `share.settings` with `name`.
    fn save_name(&self, machine: &str, name: &str) -> Result<(), Failure>;
    /// `share.join`: the joined share in state pairing.
    fn join(&self, code: &str, name: &str, machine: &str) -> Result<JoinedView, Failure>;
    /// Called at once, before `leave` runs on the background executor, so the window stops treating the share as one to show.
    fn leaving(&self, _joined: &str) {}
    /// `share.leave`: on a share that is still pairing or waiting it ends it, on an ended or failed one it forgets it.
    fn leave(&self, joined: &str) -> Result<(), Failure>;
    /// The joined share as the app knows it now.
    fn current(&self, joined: &str) -> Option<JoinedView>;
    /// The machines linked to this one, as `machine.list` has them.
    fn machines(&self) -> Vec<Value>;
}

/// The window's backend for the dialog: it notes a share the dialog leaves, so the window does not open a tab for it if the host lets
/// the guest in before the leave lands.
pub struct Guarded {
    pub inner: Arc<dyn Backend>,
    pub left: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}

impl Backend for Guarded {
    fn name(&self, machine: &str) -> Result<String, Failure> {
        self.inner.name(machine)
    }
    fn save_name(&self, machine: &str, name: &str) -> Result<(), Failure> {
        self.inner.save_name(machine, name)
    }
    fn join(&self, code: &str, name: &str, machine: &str) -> Result<JoinedView, Failure> {
        self.inner.join(code, name, machine)
    }
    fn leaving(&self, joined: &str) {
        self.left.lock().unwrap().insert(joined.to_owned());
        self.inner.leaving(joined);
    }
    fn leave(&self, joined: &str) -> Result<(), Failure> {
        self.inner.leave(joined)
    }
    fn current(&self, joined: &str) -> Option<JoinedView> {
        self.inner.current(joined)
    }
    fn machines(&self) -> Vec<Value> {
        self.inner.machines()
    }
}

pub struct DaemonBackend;

impl Backend for DaemonBackend {
    fn name(&self, machine: &str) -> Result<String, Failure> {
        let reply = crate::daemon::call("share.settings", json!({ "machine": machine }))?;
        Ok(reply["name"].as_str().unwrap_or_default().to_owned())
    }

    fn save_name(&self, machine: &str, name: &str) -> Result<(), Failure> {
        crate::daemon::call("share.settings", json!({ "machine": machine, "name": name }))?;
        Ok(())
    }

    fn join(&self, code: &str, name: &str, machine: &str) -> Result<JoinedView, Failure> {
        let mut input = json!({ "code": code, "machine": machine });
        if !name.is_empty() {
            input["name"] = json!(name);
        }
        let mut reply = crate::daemon::call("share.join", input)?;
        crate::daemon::own_ids(&mut reply);
        crate::daemon::note_joined(machine, &reply);
        let view = serde_json::from_value::<JoinedView>(reply).map_err(|e| Failure { message: format!("The daemon's answer was not a joined share: {e}"), hint: String::new(), op_id: None })?;
        Ok(view)
    }

    fn leave(&self, joined: &str) -> Result<(), Failure> {
        crate::daemon::call("share.leave", json!({ "joined": joined }))?;
        Ok(())
    }

    fn current(&self, joined: &str) -> Option<JoinedView> {
        crate::daemon::with_joined(|joined_shares| joined_shares.get(joined).cloned())
    }

    fn machines(&self) -> Vec<Value> {
        crate::daemon::with_machines(|m| m.list())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum JoinDialogEvent {
    /// Cancel, Esc or the scrim: the dialog goes.
    Close,
    /// The share is live: the dialog goes and the guest tab opens, by qualified id.
    Live(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Form,
    /// `share.join` answered: the share pairs, then waits for the host.
    Joining(String),
}

pub struct JoinDialog {
    backend: Arc<dyn Backend>,
    code: Entity<InputState>,
    name: Entity<InputState>,
    machines: Entity<Select>,
    machine: String,
    linked: Vec<Value>,
    /// The name the field was filled with from the settings: a different one is saved back on Join.
    prefilled: String,
    step: Step,
    /// A call is on its way: the primary says so and takes no click.
    working: Option<&'static str>,
    /// Cancel came while `share.join` was on its way: its answer leaves the share it made.
    abandoned: bool,
    failure: Option<Failure>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
    _watch: Task<()>,
}

impl EventEmitter<JoinDialogEvent> for JoinDialog {}

impl JoinDialog {
    pub fn new(backend: Arc<dyn Backend>, code: Option<String>, machine: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let code_field = cx.new(|cx| InputState::new(window, cx).placeholder("7-amber-kelp-lemon"));
        let name_field = cx.new(|cx| InputState::new(window, cx).placeholder("Your name"));
        let machines = cx.new(|cx| Select::new("join-machine", window, cx));
        let machine = machine.filter(|m| !m.is_empty()).unwrap_or_else(|| LOCAL.to_owned());
        let linked = backend.machines();
        let weak = cx.entity().downgrade();
        let mut subscriptions = vec![
            cx.subscribe_in(&machines, window, |this, _, SelectEvent::Change(item), window, cx| this.pick_machine(item.value.to_string(), window, cx)),
            cx.intercept_keystrokes(move |event, window, cx| {
                if weak.update(cx, |this, cx| this.key(&event.keystroke, window, cx)).unwrap_or(false) {
                    cx.stop_propagation();
                }
            }),
        ];
        subscriptions.push(cx.observe(&machines, |_, _, cx| cx.notify()));
        let has_code = code.is_some();
        if let Some(code) = code {
            code_field.update(cx, |s, cx| s.set_value(code, window, cx));
        }
        let items = crate::new_session::machine_items(&linked);
        machines.update(cx, |select, cx| {
            select.set_items(items.clone(), cx);
            select.set_selected(items.into_iter().find(|i| i.value == machine.as_str()), cx);
        });
        let focus_on = if has_code { name_field.clone() } else { code_field.clone() };
        focus_on.read(cx).focus_handle(cx).focus(window, cx);
        let mut dialog = JoinDialog {
            backend,
            code: code_field,
            name: name_field,
            machines,
            machine,
            linked,
            prefilled: String::new(),
            step: Step::Form,
            working: None,
            abandoned: false,
            failure: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
            _watch: crate::daemon::watch_view(cx, |this: &mut Self, cx| this.follow(cx)),
        };
        dialog.load_name(window, cx);
        dialog
    }

    #[cfg(test)]
    pub fn step(&self) -> &Step {
        &self.step
    }

    #[cfg(test)]
    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    #[cfg(test)]
    pub fn typed(&self, cx: &App) -> (String, String, String) {
        (self.code.read(cx).value().to_string(), self.name.read(cx).value().to_string(), self.machine.clone())
    }

    #[cfg(test)]
    pub fn type_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |s, cx| s.set_value(name.to_owned(), window, cx));
    }

    fn many_machines(&self) -> bool {
        self.linked.iter().any(|m| m["temporary"] != true && m["name"].as_str().is_some_and(|n| !n.is_empty()))
    }

    /// Each machine keeps its own guest name, so the field reloads from the chosen one. A name the person typed stays, and Join saves it
    /// to the chosen machine.
    fn pick_machine(&mut self, machine: String, window: &mut Window, cx: &mut Context<Self>) {
        if machine != self.machine {
            self.machine = machine;
            self.load_name(window, cx);
            cx.notify();
        }
    }

    /// Fills the name from the chosen machine's settings, unless the person already typed another.
    fn load_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (backend, machine) = (self.backend.clone(), self.machine.clone());
        cx.spawn_in(window, async move |this, cx| {
            let asked = machine.clone();
            let answer = cx.background_executor().spawn(async move { backend.name(&asked) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.machine != machine {
                    return;
                }
                let Ok(name) = answer else {
                    // The old machine's name no longer counts as one the settings gave, so a typed name is saved to this one.
                    this.prefilled = String::new();
                    return;
                };
                let typed = this.name.read(cx).value().to_string();
                if typed.is_empty() || typed == this.prefilled {
                    this.name.update(cx, |s, cx| s.set_value(name.clone(), window, cx));
                    this.prefilled = name;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.machines.update(cx, |select, cx| select.handle_key(keystroke, window, cx)) {
            return true;
        }
        match ui::dialog::key_answer(&keystroke.key, &keystroke.modifiers, false) {
            Some(ui::dialog::Answer::Cancel) => {
                self.cancel(cx);
                true
            }
            Some(ui::dialog::Answer::Confirm) => {
                self.primary(cx);
                true
            }
            None => false,
        }
    }

    /// Esc, the scrim, the X and Cancel close the dialog at once. A share that pairs or waits is left. While `share.join` is still on its
    /// way there is no share to leave yet: its answer leaves it.
    pub(crate) fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.working.is_some() {
            self.abandoned = true;
        }
        if let Step::Joining(id) = &self.step {
            self.leave_in_background(id.clone(), cx);
        }
        cx.emit(JoinDialogEvent::Close);
    }

    fn leave_in_background(&self, id: String, cx: &mut Context<Self>) {
        leave_in_background(self.backend.clone(), id, cx.background_executor());
    }

    fn primary(&mut self, cx: &mut Context<Self>) {
        if matches!(self.step, Step::Form) {
            self.join(cx);
        }
    }

    pub(crate) fn join(&mut self, cx: &mut Context<Self>) {
        if self.working.is_some() || !matches!(self.step, Step::Form) {
            return;
        }
        let code = self.code.read(cx).value().trim().to_owned();
        let name = self.name.read(cx).value().trim().to_owned();
        if join_hint(&code, &name).is_some() {
            return;
        }
        self.working = Some("Joining...");
        self.failure = None;
        let (backend, machine) = (self.backend.clone(), self.machine.clone());
        let leaving_backend = backend.clone();
        let save = name != self.prefilled;
        cx.spawn(async move |this, cx| {
            let saved_name = name.clone();
            let answer = cx
                .background_executor()
                .spawn(async move {
                    if save && let Err(failure) = backend.save_name(&machine, &saved_name) {
                        return Err(failure);
                    }
                    backend.join(&code, &saved_name, &machine)
                })
                .await;
            let (backend, executor) = (leaving_backend, cx.background_executor().clone());
            let orphan = answer.as_ref().ok().map(JoinedView::qualified_id);
            let applied = this.update(cx, |this, cx| {
                this.working = None;
                if this.abandoned {
                    return false;
                }
                match answer {
                    Ok(view) => {
                        this.prefilled = name;
                        this.step = Step::Joining(view.qualified_id());
                        this.follow(cx);
                    }
                    Err(failure) => this.failure = Some(clean(failure)),
                }
                cx.notify();
                true
            });
            if !applied.unwrap_or(false)
                && let Some(id) = orphan
            {
                leave_in_background(backend, id, &executor);
            }
        })
        .detach();
        cx.notify();
    }

    /// The joined share moved: a live one closes the dialog into the guest tab, a failed or ended one goes back to the form with the
    /// reason, and the share is forgotten so it does not linger in the daemon.
    pub(crate) fn follow(&mut self, cx: &mut Context<Self>) {
        let Step::Joining(id) = self.step.clone() else { return };
        match self.backend.current(&id) {
            Some(view) if matches!(view.state, JoinedState::Live | JoinedState::Offline) => cx.emit(JoinDialogEvent::Live(id)),
            Some(view) if view.is_over() => {
                let message = view
                    .error
                    .clone()
                    .filter(|e| !e.trim().is_empty())
                    .or_else(|| view.ended_words(|_| String::new()).map(|words| format!("{}.", words.trim_end())))
                    .unwrap_or_else(|| "The share did not start.".to_owned());
                self.failure = Some(clean(Failure { message, hint: String::new(), op_id: None }));
                self.step = Step::Form;
                self.leave_in_background(id, cx);
            }
            Some(_) => {}
            None => {
                self.failure = Some(Failure { message: "The share is gone.".to_owned(), hint: String::new(), op_id: None });
                self.step = Step::Form;
            }
        }
        cx.notify();
    }

    fn joining_view(&self) -> Option<JoinedView> {
        let Step::Joining(id) = &self.step else { return None };
        self.backend.current(id)
    }

    fn steps(&self, view: Option<&JoinedView>) -> Vec<AnyElement> {
        let waiting = view.is_some_and(|v| v.state == JoinedState::Waiting);
        let done = |words: &str| step_row(Some(Icon::Check), words.to_owned());
        let busy = |words: &str| step_row(None, words.to_owned());
        let mut rows = Vec::new();
        if waiting {
            rows.push(done("Code checked. The connection is encrypted end to end."));
            rows.push(busy("Waiting for the host to let you in"));
        } else {
            rows.push(busy("Checking the code..."));
        }
        rows
    }

    fn words_block(&self, view: &JoinedView) -> Option<AnyElement> {
        let words = view.words.as_ref()?.iter().map(|w| clean_text(w)).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-");
        if words.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(z(crate::conversation_view::space::TIGHT))
                .child(ui::section_label("Connected"))
                .child(
                    div()
                        .id("join-words")
                        .debug_selector(|| "join-words".into())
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
                        .text_color(c("foreground"))
                        .child(words),
                )
                .child(note("The words show the link is up. They do not show who is on the other end."))
                .into_any_element(),
        )
    }
}

/// Why Join cannot act yet, or none when it can. It is the tooltip of the faded button.
fn join_hint(code: &str, name: &str) -> Option<&'static str> {
    match (code.is_empty(), name.is_empty()) {
        (true, true) => Some("Enter the code and your name to join"),
        (true, false) => Some("Enter the code to join"),
        (false, true) => Some("Enter your name to join"),
        (false, false) => None,
    }
}

/// A failure's words as the dialog shows them: the host and the transport write them, so control characters and look-alikes go.
fn clean(failure: Failure) -> Failure {
    Failure { message: clean_message(&failure.message), hint: clean_message(&failure.hint), op_id: failure.op_id }
}

/// `share.leave` for a share nobody holds a dialog for. A failure goes to the log with the share's id and never the code.
fn leave_in_background(backend: Arc<dyn Backend>, id: String, executor: &BackgroundExecutor) {
    backend.leaving(&id);
    executor
        .spawn(async move {
            if let Err(failure) = backend.leave(&id) {
                tracing::warn!("share.leave of {id} after the join dialog: {}", clean_message(&failure.message));
            }
        })
        .detach();
}

fn note(words: impl Into<SharedString>) -> AnyElement {
    div().text_size(z(tokens::text::BODY)).text_color(c("muted")).child(words.into()).into_any_element()
}

/// One step of the join: a check once it is done, the spinner while it runs.
fn step_row(done: Option<Icon>, words: String) -> AnyElement {
    let mark = match done {
        Some(icon) => ui::icon(icon, sidebar_icons::ROW_ICON, c("muted")).into_any_element(),
        None => ui::status_mark::spinner(sidebar_icons::ROW_ICON, c("muted")).into_any_element(),
    };
    div()
        .flex()
        .items_center()
        .gap(z(crate::conversation_view::space::ROW))
        .text_size(z(tokens::text::BODY))
        .text_color(c("foreground"))
        .child(div().flex_none().child(mark))
        .child(div().flex_1().min_w_0().child(words))
        .into_any_element()
}

impl Render for JoinDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        let weak = cx.entity().downgrade();
        let dismiss = move |_: &mut Window, cx: &mut App| {
            weak.update(cx, |this, cx| this.cancel(cx)).ok();
        };
        let band = self.failure.as_ref().map(|f| error_band(f.message.clone(), Some(f.hint.clone().into())));
        let joining = self.joining_view();
        let in_form = matches!(self.step, Step::Form);
        let mut dialog = Dialog::new("join-dialog-panel", "Join a shared conversation", Icon::Share);
        if !in_form {
            dialog = dialog.subtitle(masked_link(self.code.read(cx).value().trim()));
        }
        let body: Vec<AnyElement> = if in_form {
            let code_focused = self.code.read(cx).focus_handle(cx).is_focused(window);
            let name_focused = self.name.read(cx).focus_handle(cx).is_focused(window);
            let mut rows = vec![
                text_field("Code or invite link", false, &self.code, code_focused).into_any_element(),
                div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("The person sharing gives you this. A code works once. An invite link works for a few guests.").into_any_element(),
                text_field("Your name", false, &self.name, name_focused).into_any_element(),
                div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("Shown to the host. Nothing else about this computer is sent.").into_any_element(),
            ];
            if self.many_machines() {
                rows.push(form_field("Machine", false, self.machines.clone()).into_any_element());
            }
            rows
        } else {
            let mut rows = self.steps(joining.as_ref());
            rows.extend(joining.as_ref().and_then(|view| self.words_block(view)));
            rows
        };
        let primary_label = match (&self.working, in_form) {
            (Some(words), _) => (*words).to_owned(),
            (None, true) => "Join".to_owned(),
            (None, false) => "Waiting...".to_owned(),
        };
        let hint = join_hint(self.code.read(cx).value().trim(), self.name.read(cx).value().trim());
        let can_join = in_form && self.working.is_none() && hint.is_none();
        let primary = Button::new("join-primary", primary_label, ButtonKind::Primary)
            .kbd("\u{21b5}")
            .disabled(!can_join)
            .when_some(hint.filter(|_| in_form && self.working.is_none()), |button, hint| button.tip(hint))
            .on_click(cx.listener(|this, _, _, cx| this.primary(cx)));
        let cancel = Button::new("join-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|this, _, _, cx| this.cancel(cx)));
        let dialog = body.into_iter().fold(dialog, Dialog::child).error(band).actions(cancel, primary).on_dismiss(dismiss);
        div().id("join-dialog").absolute().inset_0().track_focus(&self.focus).child(dialog)
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{Backend, JoinDialog, JoinDialogEvent, JoinedView, Step, code_from_link};
    use crate::new_session::Failure;
    use gpui::{AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    fn view(state: &str, extra: Value) -> JoinedView {
        let mut raw = json!({ "id": "sj-1", "machine": "local", "state": state, "name": "Alex", "working": false, "revision": 0, "created_at": 1 });
        raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(raw).unwrap()
    }

    #[derive(Clone)]
    struct Fake {
        calls: Arc<Mutex<Vec<String>>>,
        name: &'static str,
        joined: Arc<Mutex<Option<JoinedView>>>,
        join_error: Arc<Mutex<Option<Failure>>>,
        machines: Vec<Value>,
        failing_names: Vec<&'static str>,
    }

    impl Fake {
        fn new() -> Fake {
            Fake { calls: Default::default(), name: "Alex", joined: Default::default(), join_error: Default::default(), machines: Vec::new(), failing_names: Vec::new() }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        fn set(&self, view: JoinedView) {
            *self.joined.lock().unwrap() = Some(view);
        }
    }

    impl Backend for Fake {
        fn name(&self, machine: &str) -> Result<String, Failure> {
            self.calls.lock().unwrap().push(format!("name {machine}"));
            if self.failing_names.contains(&machine) {
                return Err(Failure { message: "unreachable".into(), hint: String::new(), op_id: None });
            }
            Ok(self.name.to_owned())
        }
        fn save_name(&self, machine: &str, name: &str) -> Result<(), Failure> {
            self.calls.lock().unwrap().push(format!("save_name {machine} {name}"));
            Ok(())
        }
        fn join(&self, code: &str, name: &str, machine: &str) -> Result<JoinedView, Failure> {
            self.calls.lock().unwrap().push(format!("join {code}|{name}|{machine}"));
            if let Some(failure) = self.join_error.lock().unwrap().clone() {
                return Err(failure);
            }
            let pairing = view("pairing", json!({ "machine": machine }));
            self.set(pairing.clone());
            Ok(pairing)
        }
        fn leave(&self, joined: &str) -> Result<(), Failure> {
            self.calls.lock().unwrap().push(format!("leave {joined}"));
            Ok(())
        }
        fn current(&self, _: &str) -> Option<JoinedView> {
            self.joined.lock().unwrap().clone()
        }
        fn machines(&self) -> Vec<Value> {
            self.machines.clone()
        }
    }

    struct Host {
        dialog: Entity<JoinDialog>,
        events: Vec<JoinDialogEvent>,
        _events: Subscription,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.dialog.clone())
        }
    }

    fn open<'a>(cx: &'a mut TestAppContext, fake: &Fake, code: Option<&str>) -> (Entity<Host>, &'a mut VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let (fake, code) = (fake.clone(), code.map(str::to_owned));
        let (host, cx) = cx.add_window_view(|window, cx| {
            let dialog = cx.new(|cx| JoinDialog::new(Arc::new(fake), code, None, window, cx));
            let events = cx.subscribe(&dialog, |this: &mut Host, _, event: &JoinDialogEvent, _| this.events.push(event.clone()));
            Host { dialog, events: Vec::new(), _events: events }
        });
        cx.run_until_parked();
        (host, cx)
    }

    fn dialog(host: &Entity<Host>, cx: &mut VisualTestContext) -> Entity<JoinDialog> {
        cx.read(|cx| host.read(cx).dialog.clone())
    }

    fn events(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<JoinDialogEvent> {
        cx.read(|cx| host.read(cx).events.clone())
    }

    fn step(host: &Entity<Host>, cx: &mut VisualTestContext) -> Step {
        cx.read(|cx| host.read(cx).dialog.read(cx).step().clone())
    }

    fn typed(host: &Entity<Host>, cx: &mut VisualTestContext) -> (String, String, String) {
        cx.read(|cx| host.read(cx).dialog.read(cx).typed(cx))
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        draw(cx);
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    fn follow(host: &Entity<Host>, cx: &mut VisualTestContext) {
        let dialog = dialog(host, cx);
        dialog.update(cx, |dialog, cx| dialog.follow(cx));
        cx.run_until_parked();
    }

    fn type_name(host: &Entity<Host>, cx: &mut VisualTestContext, name: &'static str) {
        let dialog = dialog(host, cx);
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.type_name(name, window, cx)));
    }

    #[test]
    fn a_join_link_gives_its_code_and_nothing_else_does() {
        assert_eq!(code_from_link("ktrlr://join#7-amber-kelp-lemon").as_deref(), Some("7-amber-kelp-lemon"));
        assert_eq!(code_from_link("ktrlr://join#"), None);
        assert_eq!(code_from_link("ktrlr://join"), None);
        assert_eq!(code_from_link("ktrlr://file/box/a.md"), None);
        assert_eq!(code_from_link("https://join#7-amber-kelp-lemon"), None);
    }

    #[gpui::test]
    fn the_codes_field_is_filled_from_a_link_and_the_name_from_the_machines_settings(cx: &mut TestAppContext) {
        let fake = Fake::new();
        let (host, cx) = open(cx, &fake, Some("7-amber-kelp-lemon"));
        assert_eq!(typed(&host, cx), ("7-amber-kelp-lemon".to_owned(), "Alex".to_owned(), "local".to_owned()));
        assert_eq!(fake.calls(), ["name local"], "the name comes from this computer's settings, and nothing else has been asked");
        assert_eq!(step(&host, cx), Step::Form);
    }

    #[gpui::test]
    fn join_sends_the_code_the_name_and_the_machine_and_saves_a_name_that_changed(cx: &mut TestAppContext) {
        let fake = Fake::new();
        let (host, cx) = open(cx, &fake, Some("7-amber-kelp-lemon"));
        type_name(&host, cx, "Alex Kim");
        click(cx, "join-primary");
        assert_eq!(fake.calls(), ["name local", "save_name local Alex Kim", "join 7-amber-kelp-lemon|Alex Kim|local"]);
        assert_eq!(step(&host, cx), Step::Joining("local/sj-1".to_owned()));

        let kept = Fake::new();
        let (host, cx) = open(cx, &kept, Some("3-lemon-orbit-amber"));
        click(cx, "join-primary");
        assert_eq!(kept.calls(), ["name local", "join 3-lemon-orbit-amber|Alex|local"], "the name the settings gave is not saved back");
        assert_eq!(step(&host, cx), Step::Joining("local/sj-1".to_owned()));
    }

    const INVITE: &str = "invite-k7m2qxabcdefghijklmnopqrstuvwxyz234567abcdefghijkl";

    #[test]
    fn an_invite_link_gives_its_ticket_to_the_field_as_a_code_does() {
        assert_eq!(code_from_link(&format!("ktrlr://join#{INVITE}")).as_deref(), Some(INVITE), "the daemon parses a ticket, so the field takes what follows the #");
    }

    #[gpui::test]
    fn the_join_field_takes_an_invite_link_or_its_ticket_and_passes_the_text_to_the_daemon_as_typed(cx: &mut TestAppContext) {
        let link = format!("ktrlr://join#{INVITE}");
        for text in [link.as_str(), INVITE] {
            let fake = Fake::new();
            let (host, cx) = open(cx, &fake, Some(text));
            assert_eq!(typed(&host, cx).0, text);
            click(cx, "join-primary");
            assert_eq!(fake.calls(), ["name local", format!("join {text}|Alex|local").as_str()], "an invite joins like a code: one field, one call");
            assert_eq!(step(&host, cx), Step::Joining("local/sj-1".to_owned()));
        }
    }

    #[gpui::test]
    fn a_failed_invite_keeps_the_field_and_shows_the_daemons_words_in_the_error_band(cx: &mut TestAppContext) {
        let fake = Fake::new();
        *fake.join_error.lock().unwrap() = Some(Failure { message: "This invite is used up".into(), hint: String::new(), op_id: None });
        let link = format!("ktrlr://join#{INVITE}");
        let (host, cx) = open(cx, &fake, Some(link.as_str()));
        click(cx, "join-primary");
        assert_eq!(step(&host, cx), Step::Form);
        let message = cx.read(|cx| host.read(cx).dialog.read(cx).failure().map(|f| f.message.clone()));
        assert_eq!(message.as_deref(), Some("This invite is used up"));
        assert!(typed(&host, cx).0.contains(INVITE), "what was typed stays, so another try needs no typing");
    }

    #[gpui::test]
    fn join_waits_for_a_code(cx: &mut TestAppContext) {
        let fake = Fake::new();
        let (host, cx) = open(cx, &fake, None);
        draw(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(fake.calls(), ["name local"], "with no code, Enter joins nothing");
        assert_eq!(step(&host, cx), Step::Form);
    }

    #[gpui::test]
    fn waiting_shows_the_steps_and_the_connection_words_and_cancel_leaves_the_share(cx: &mut TestAppContext) {
        let fake = Fake::new();
        let (host, cx) = open(cx, &fake, Some("7-amber-kelp-lemon"));
        click(cx, "join-primary");
        draw(cx);
        assert!(cx.debug_bounds("join-words").is_none(), "no words before the host's side answered");
        fake.set(view("waiting", json!({ "words": ["lemon", "orbit"] })));
        follow(&host, cx);
        draw(cx);
        assert!(cx.debug_bounds("join-words").is_some(), "the two words show while the host decides");
        assert!(events(&host, cx).is_empty());
        click(cx, "join-cancel");
        assert_eq!(events(&host, cx), [JoinDialogEvent::Close]);
        assert_eq!(fake.calls().last().map(String::as_str), Some("leave local/sj-1"), "Cancel while pairing or waiting leaves the share");
    }

    #[gpui::test]
    fn a_failed_join_keeps_what_was_typed_says_why_and_forgets_the_share(cx: &mut TestAppContext) {
        let fake = Fake::new();
        let (host, cx) = open(cx, &fake, Some("7-amber-kelp-help"));
        type_name(&host, cx, "Alex Kim");
        click(cx, "join-primary");
        fake.set(view("failed", json!({ "error": "That code didn't work, and it is now off. Ask the host for a new one." })));
        follow(&host, cx);
        assert_eq!(step(&host, cx), Step::Form, "the form is back");
        assert_eq!(typed(&host, cx), ("7-amber-kelp-help".to_owned(), "Alex Kim".to_owned(), "local".to_owned()), "what was typed stays");
        let message = cx.read(|cx| host.read(cx).dialog.read(cx).failure().map(|f| f.message.clone()));
        assert_eq!(message.as_deref(), Some("That code didn't work, and it is now off. Ask the host for a new one."));
        assert_eq!(fake.calls().last().map(String::as_str), Some("leave local/sj-1"), "the failed share is forgotten");
        assert!(events(&host, cx).is_empty(), "the dialog stays open");
    }

    #[gpui::test]
    fn a_host_who_turns_the_guest_away_says_so_in_the_dialog(cx: &mut TestAppContext) {
        let fake = Fake::new();
        let (host, cx) = open(cx, &fake, Some("7-amber-kelp-lemon"));
        click(cx, "join-primary");
        fake.set(view("ended", json!({ "host": "Priya", "ended": { "reason": "denied", "at": 5 } })));
        follow(&host, cx);
        let message = cx.read(|cx| host.read(cx).dialog.read(cx).failure().map(|f| f.message.clone()));
        assert_eq!(message.as_deref(), Some("Priya didn't let you in."));
    }

    #[gpui::test]
    fn a_daemon_that_refuses_the_join_leaves_the_form_with_its_words(cx: &mut TestAppContext) {
        let fake = Fake::new();
        *fake.join_error.lock().unwrap() = Some(Failure { message: "give the code the host gave".into(), hint: String::new(), op_id: None });
        let (host, cx) = open(cx, &fake, Some("x"));
        click(cx, "join-primary");
        assert_eq!(step(&host, cx), Step::Form);
        let message = cx.read(|cx| host.read(cx).dialog.read(cx).failure().map(|f| f.message.clone()));
        assert_eq!(message.as_deref(), Some("give the code the host gave"));
        assert_eq!(typed(&host, cx).0, "x");
    }

    #[gpui::test]
    fn a_live_share_closes_the_dialog_into_the_guest_tab(cx: &mut TestAppContext) {
        let fake = Fake::new();
        let (host, cx) = open(cx, &fake, Some("7-amber-kelp-lemon"));
        click(cx, "join-primary");
        fake.set(view("live", json!({ "host": "Priya", "agent": "claude" })));
        follow(&host, cx);
        assert_eq!(events(&host, cx), [JoinDialogEvent::Live("local/sj-1".to_owned())]);
        assert!(!fake.calls().iter().any(|c| c.starts_with("leave")), "a live share is not left");
    }

    #[gpui::test]
    fn escape_cancels_the_form_and_enter_joins(cx: &mut TestAppContext) {
        let fake = Fake::new();
        let (host, cx) = open(cx, &fake, Some("7-amber-kelp-lemon"));
        draw(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(step(&host, cx), Step::Joining("local/sj-1".to_owned()), "Enter takes the primary action");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(events(&host, cx), [JoinDialogEvent::Close]);
        assert_eq!(fake.calls().last().map(String::as_str), Some("leave local/sj-1"), "Esc while waiting leaves");

        let idle = Fake::new();
        let (host, cx) = open(cx, &idle, None);
        draw(cx);
        cx.simulate_keystrokes("escape");
        assert_eq!(events(&host, cx), [JoinDialogEvent::Close]);
        assert_eq!(idle.calls(), ["name local"], "cancelling the form calls nothing");
    }

    #[gpui::test]
    fn the_machine_is_asked_only_when_another_machine_is_linked(cx: &mut TestAppContext) {
        let alone = Fake::new();
        let (host, cx) = open(cx, &alone, None);
        assert!(!cx.read(|cx| host.read(cx).dialog.read(cx).many_machines()));
        let mut linked = Fake::new();
        linked.machines = vec![json!({ "name": "box", "link": "connected" })];
        let (host, cx) = open(cx, &linked, None);
        assert!(cx.read(|cx| host.read(cx).dialog.read(cx).many_machines()));
    }

    #[gpui::test]
    fn join_stays_faded_until_the_code_and_the_name_are_filled_and_says_why(cx: &mut TestAppContext) {
        assert_eq!(super::join_hint("", ""), Some("Enter the code and your name to join"));
        assert_eq!(super::join_hint("", "Alex"), Some("Enter the code to join"));
        assert_eq!(super::join_hint("7-amber-kelp-lemon", ""), Some("Enter your name to join"));
        assert_eq!(super::join_hint("7-amber-kelp-lemon", "Alex"), None);

        let mut fake = Fake::new();
        fake.name = "";
        let (host, cx) = open(cx, &fake, Some("7-amber-kelp-lemon"));
        click(cx, "join-primary");
        assert_eq!(fake.calls(), ["name local"], "no name: a click on the faded Join calls nothing");
        assert_eq!(step(&host, cx), Step::Form);
        type_name(&host, cx, "Alex");
        click(cx, "join-primary");
        assert_eq!(step(&host, cx), Step::Joining("local/sj-1".to_owned()), "with both, Join works");
    }

    #[gpui::test]
    fn cancel_while_the_join_is_on_its_way_closes_and_the_answer_leaves_the_share(cx: &mut TestAppContext) {
        let fake = Fake::new();
        let (host, cx) = open(cx, &fake, Some("7-amber-kelp-lemon"));
        let dialog = dialog(&host, cx);
        dialog.update(cx, |dialog, cx| {
            dialog.join(cx);
            dialog.cancel(cx);
        });
        cx.run_until_parked();
        assert_eq!(events(&host, cx), [JoinDialogEvent::Close], "Esc and Cancel close the dialog at once");
        assert_eq!(fake.calls().last().map(String::as_str), Some("leave local/sj-1"), "the share the join made is left");
        assert_eq!(step(&host, cx), Step::Form, "the abandoned answer opens nothing");
    }

    #[gpui::test]
    fn the_name_reloads_for_the_chosen_machine_and_a_typed_name_is_saved_to_it(cx: &mut TestAppContext) {
        let fake = Fake::new();
        let (host, cx) = open(cx, &fake, Some("7-amber-kelp-lemon"));
        let dialog = dialog(&host, cx);
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.pick_machine("box".to_owned(), window, cx)));
        cx.run_until_parked();
        assert_eq!(fake.calls(), ["name local", "name box"], "the chosen machine's name is asked");
        type_name(&host, cx, "Alex Kim");
        click(cx, "join-primary");
        assert_eq!(&fake.calls()[2..], ["save_name box Alex Kim", "join 7-amber-kelp-lemon|Alex Kim|box"], "a changed name is saved to the machine that joins");
    }

    #[gpui::test]
    fn the_words_of_a_failure_are_cleaned_before_they_show(cx: &mut TestAppContext) {
        let fake = Fake::new();
        *fake.join_error.lock().unwrap() = Some(Failure { message: "no\u{202e}route\u{7}\n".into(), hint: "try\u{200b} again".into(), op_id: None });
        let (host, cx) = open(cx, &fake, Some("x"));
        click(cx, "join-primary");
        let shown = cx.read(|cx| host.read(cx).dialog.read(cx).failure().map(|f| (f.message.clone(), f.hint.clone())));
        assert_eq!(shown, Some(("noroute".to_owned(), "try again".to_owned())));
    }

    #[gpui::test]
    fn a_name_read_that_fails_for_the_new_machine_still_saves_the_typed_name_to_it(cx: &mut TestAppContext) {
        let mut fake = Fake::new();
        fake.failing_names = vec!["box"];
        let (host, cx) = open(cx, &fake, Some("7-amber-kelp-lemon"));
        let dialog = dialog(&host, cx);
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.pick_machine("box".to_owned(), window, cx)));
        cx.run_until_parked();
        click(cx, "join-primary");
        assert_eq!(&fake.calls()[2..], ["save_name box Alex", "join 7-amber-kelp-lemon|Alex|box"], "the name that came from the old machine is saved to the new one");
    }
}
