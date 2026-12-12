//! Checkout settings of one repository on one machine: how its new sessions are checked out (a full clone or a worktree) and
//! whether those checkouts are copied on write. The values live in that machine's daemon.json; the dialog reads and writes them
//! through `repo_checkout.show` and `repo_checkout.set`, which the hub forwards to the named machine.

use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::daemon::LOCAL_MACHINE;
use crate::settings::{color as c, z};
use crate::ui::dialog::{Answer, key_answer};
use crate::ui::form::{error_band, form_field};
use crate::ui::{Button, ButtonKind, Dialog, Icon, Load, Switch, connection_strip, segment, segmented, setting, shell, tokens};

/// How a new session checks the repository out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    Full,
    Worktree,
}

impl Strategy {
    fn word(self) -> &'static str {
        match self {
            Strategy::Full => "full",
            Strategy::Worktree => "worktree",
        }
    }

    fn parse(word: &str) -> Option<Strategy> {
        match word {
            "full" => Some(Strategy::Full),
            "worktree" => Some(Strategy::Worktree),
            _ => None,
        }
    }
}

/// What the daemon applies to a new session of the repository (`RepoCheckoutOut`).
#[derive(Clone, Debug, PartialEq)]
pub struct Checkout {
    pub strategy: Strategy,
    pub full: bool,
    pub worktree: bool,
    /// Whether the machine can clone files (macOS).
    pub supported: bool,
}

impl Checkout {
    pub fn from_json(reply: &Value) -> Option<Checkout> {
        let cow = &reply["applied_copy_on_write"];
        Some(Checkout {
            strategy: Strategy::parse(reply["applied_clone"].as_str()?)?,
            full: cow["full"].as_bool()?,
            worktree: cow["worktree"].as_bool()?,
            supported: reply["copy_on_write_supported"].as_bool()?,
        })
    }

    fn draft(&self) -> Draft {
        Draft { strategy: self.strategy, full: self.full, worktree: self.worktree }
    }
}

/// The three choices the dialog edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Draft {
    pub strategy: Strategy,
    pub full: bool,
    pub worktree: bool,
}

/// The `repo_checkout.set` fields that differ from what the machine has, or None when nothing does. A machine that
/// cannot copy on write is never sent a copy-on-write field, since the toggles are not offered there.
pub fn changes(was: &Checkout, now: &Draft) -> Option<Value> {
    let mut out = serde_json::Map::new();
    if now.strategy != was.strategy {
        out.insert("clone".into(), json!(now.strategy.word()));
    }
    if was.supported {
        if now.full != was.full {
            out.insert("copy_on_write_full".into(), json!(now.full));
        }
        if now.worktree != was.worktree {
            out.insert("copy_on_write_worktree".into(), json!(now.worktree));
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

/// What the two copy-on-write switches do: they stay on screen so nothing moves when the answer arrives, and say why when they
/// cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Toggles {
    Live,
    Off(&'static str),
}

pub const WAITING: &str = "Waiting for the machine.";
pub const NOT_SUPPORTED: &str = "Copy on write needs macOS, so this machine makes plain checkouts.";
const HELP: &str = "Copies come from a cache of the repository that is fetched first (APFS clonefile), so a large repository is ready in seconds. macOS only.";

pub fn toggles(load: &Load<Checkout>, saving: bool) -> Toggles {
    match load {
        Load::Ready(checkout) if checkout.supported && !saving => Toggles::Live,
        Load::Ready(checkout) if checkout.supported => Toggles::Off(WAITING),
        Load::Ready(_) => Toggles::Off(NOT_SUPPORTED),
        Load::Loading | Load::Failed(_) => Toggles::Off(WAITING),
    }
}

/// The dialog's data: `repo_checkout.show` and `.set`. Both block, so the dialog runs them on the background executor.
pub trait Backend: Send + Sync + 'static {
    fn show(&self, remote: &str, machine: &str) -> Result<Checkout, String>;
    /// `changes` is what `changes()` made; the answer is the checkout after the write.
    fn set(&self, remote: &str, machine: &str, changes: Value) -> Result<Checkout, String>;
}

pub struct DaemonBackend;

impl DaemonBackend {
    fn answer(reply: Result<Value, impl std::fmt::Display>) -> Result<Checkout, String> {
        let reply = reply.map_err(|e| e.to_string())?;
        Checkout::from_json(&reply).ok_or_else(|| "the daemon's answer has no checkout settings".to_owned())
    }
}

impl Backend for DaemonBackend {
    fn show(&self, remote: &str, machine: &str) -> Result<Checkout, String> {
        Self::answer(crate::daemon::call("repo_checkout.show", json!({ "remote": remote, "machine": machine })))
    }

    fn set(&self, remote: &str, machine: &str, changes: Value) -> Result<Checkout, String> {
        let mut input = changes;
        input["remote"] = json!(remote);
        input["machine"] = json!(machine);
        Self::answer(crate::daemon::call("repo_checkout.set", input))
    }
}

/// Never answers: a window test has no daemon to ask.
pub struct NoDaemon;

impl Backend for NoDaemon {
    fn show(&self, _: &str, _: &str) -> Result<Checkout, String> {
        Err("no daemon".into())
    }

    fn set(&self, _: &str, _: &str, _: Value) -> Result<Checkout, String> {
        Err("no daemon".into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoCheckoutEvent {
    Close,
}

pub struct RepoCheckout {
    backend: Arc<dyn Backend>,
    remote: String,
    machine: String,
    load: Load<Checkout>,
    draft: Draft,
    saving: bool,
    /// A refused save, or a failed read on this computer: the dialog stays open with what was picked.
    error: Option<String>,
    focus: FocusHandle,
    _keys: Subscription,
}

impl EventEmitter<RepoCheckoutEvent> for RepoCheckout {}

impl RepoCheckout {
    /// `remote` is what the repository group names (`owner/repo`); `machine` is None for this computer.
    pub fn new(backend: Arc<dyn Backend>, remote: String, machine: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let machine = machine.unwrap_or_else(|| LOCAL_MACHINE.to_owned());
        let weak = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let k = &event.keystroke;
            let Some(this) = weak.upgrade() else { return };
            let handled = this.update(cx, |this, cx| match key_answer(&k.key, &k.modifiers, false) {
                Some(Answer::Cancel) => {
                    cx.emit(RepoCheckoutEvent::Close);
                    true
                }
                Some(Answer::Confirm) => {
                    this.save(window, cx);
                    true
                }
                None => this.arrow(&k.key, &k.modifiers, cx),
            });
            if handled {
                cx.stop_propagation();
            }
        });
        let mut this = RepoCheckout {
            backend,
            remote,
            machine,
            load: Load::Loading,
            draft: Draft { strategy: Strategy::Full, full: false, worktree: false },
            saving: false,
            error: None,
            focus: cx.focus_handle(),
            _keys: keys,
        };
        this.fetch(window, cx);
        this
    }

    fn fetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (backend, remote, machine) = (self.backend.clone(), self.remote.clone(), self.machine.clone());
        let read = cx.background_executor().spawn(async move { backend.show(&remote, &machine) });
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| this.loaded(result, cx)).ok();
        })
        .detach();
    }

    fn loaded(&mut self, result: Result<Checkout, String>, cx: &mut Context<Self>) {
        match result {
            Ok(checkout) => {
                self.draft = checkout.draft();
                self.load = Load::Ready(checkout);
            }
            Err(error) => self.load = Load::Failed(error.into()),
        }
        cx.notify();
    }

    fn is_local(&self) -> bool {
        self.machine == LOCAL_MACHINE
    }

    fn ready(&self) -> Option<&Checkout> {
        match &self.load {
            Load::Ready(checkout) => Some(checkout),
            _ => None,
        }
    }

    fn editable(&self) -> bool {
        self.ready().is_some() && !self.saving
    }

    /// What a save would send.
    pub fn pending(&self) -> Option<Value> {
        changes(self.ready()?, &self.draft)
    }

    pub fn set_strategy(&mut self, strategy: Strategy, cx: &mut Context<Self>) {
        if self.editable() {
            self.draft.strategy = strategy;
            self.error = None;
            cx.notify();
        }
    }

    pub fn set_full(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.editable() && toggles(&self.load, self.saving) == Toggles::Live {
            self.draft.full = on;
            self.error = None;
            cx.notify();
        }
    }

    pub fn set_worktree(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.editable() && toggles(&self.load, self.saving) == Toggles::Live {
            self.draft.worktree = on;
            self.error = None;
            cx.notify();
        }
    }

    fn arrow(&mut self, key: &str, modifiers: &Modifiers, cx: &mut Context<Self>) -> bool {
        let to = match key {
            "left" => Strategy::Full,
            "right" => Strategy::Worktree,
            _ => return false,
        };
        if modifiers.modified() || !self.editable() {
            return false;
        }
        self.set_strategy(to, cx);
        true
    }

    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(changes) = self.pending() else { return };
        self.saving = true;
        self.error = None;
        cx.notify();
        let (backend, remote, machine) = (self.backend.clone(), self.remote.clone(), self.machine.clone());
        let write = cx.background_executor().spawn(async move { backend.set(&remote, &machine, changes) });
        cx.spawn_in(window, async move |this, cx| {
            let result = write.await;
            this.update(cx, |this, cx| this.saved(result, cx)).ok();
        })
        .detach();
    }

    fn saved(&mut self, result: Result<Checkout, String>, cx: &mut Context<Self>) {
        self.saving = false;
        match result {
            Ok(_) => cx.emit(RepoCheckoutEvent::Close),
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    /// The strip of a machine that did not answer, in a slot that stays when it is empty so the dialog never changes height.
    /// A failure on this computer, and a refused save, use the error band.
    fn bottom(&self) -> Option<AnyElement> {
        if let Some(error) = &self.error {
            return Some(error_band(error.clone(), None).into_any_element());
        }
        match (&self.load, self.is_local()) {
            (Load::Failed(error), true) => Some(error_band(error.clone(), None).into_any_element()),
            (_, true) => None,
            (load, false) => {
                let lines = match load {
                    Load::Failed(error) => vec![connection_strip::line(&self.machine, error)],
                    _ => Vec::new(),
                };
                Some(div().h(z(shell::FOOTER)).children(connection_strip::strip("repo-checkout-strip", lines)).into_any_element())
            }
        }
    }

    fn subtitle(&self) -> String {
        if self.is_local() { self.remote.clone() } else { format!("{} on {}", self.remote, self.machine) }
    }

    #[cfg(test)]
    pub fn load(&self) -> &Load<Checkout> {
        &self.load
    }
}

impl Render for RepoCheckout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        let editable = self.editable();
        let toggles = toggles(&self.load, self.saving);
        let live = toggles == Toggles::Live;
        let note = if toggles == Toggles::Off(NOT_SUPPORTED) { NOT_SUPPORTED } else { HELP };
        let choice = |id: &'static str, label: &'static str, strategy: Strategy| {
            segment(id, label, None, self.draft.strategy == strategy)
                .when(!editable, |d| d.opacity(tokens::fade::DISABLED).cursor(CursorStyle::OperationNotAllowed))
                .when(editable, |d| d.on_click(cx.listener(move |this, _, _, cx| this.set_strategy(strategy, cx))))
        };
        let switch_row = |id: &'static str, title: &'static str, on: bool, set: fn(&mut RepoCheckout, bool, &mut Context<RepoCheckout>)| {
            let entity = cx.entity().downgrade();
            setting::row(
                div().text_size(z(tokens::text::BODY)).text_color(c("foreground")).child(title),
                None,
                Switch::new(id, on).label(title).disabled(!live).on_change(move |next, _, cx| {
                    entity.update(cx, |this, cx| set(this, next, cx)).ok();
                }),
            )
            .into_any_element()
        };
        let weak = cx.entity().downgrade();
        let primary = if self.saving { "Saving..." } else { "Save" };
        div().id("repo-checkout").absolute().inset_0().track_focus(&self.focus).child(
            Dialog::new("repo-checkout-panel", "Checkout settings", Icon::GitBranch)
                .subtitle(self.subtitle())
                .child(form_field(
                    "New sessions",
                    false,
                    segmented().child(choice("repo-checkout-full", "Full clone", Strategy::Full)).child(choice("repo-checkout-worktree", "Worktree", Strategy::Worktree)),
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(z(8.0))
                        .child(setting::card([
                            switch_row("repo-checkout-cow-full", "Copy full clones on write", self.draft.full, |this, on, cx| this.set_full(on, cx)),
                            switch_row("repo-checkout-cow-worktree", "Copy worktrees on write", self.draft.worktree, |this, on, cx| this.set_worktree(on, cx)),
                        ]))
                        .child(div().min_h(z(2.0 * setting::ABOUT_LINE)).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(note)),
                )
                .error(self.bottom())
                .actions(
                    Button::new("repo-checkout-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(RepoCheckoutEvent::Close))),
                    Button::new("repo-checkout-save", primary, ButtonKind::Primary)
                        .kbd("\u{21b5}")
                        .disabled(self.pending().is_none() || self.saving)
                        .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                )
                .on_dismiss(move |_, cx| {
                    weak.update(cx, |_, cx| cx.emit(RepoCheckoutEvent::Close)).ok();
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use gpui::{Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, Window, div};
    use serde_json::json;

    use super::{Backend, Checkout, Draft, Load, NOT_SUPPORTED, RepoCheckout, Strategy, Toggles, Value, WAITING, changes, toggles};
    use gpui::AppContext as _;
    use std::sync::Arc;

    fn checkout(strategy: Strategy, full: bool, worktree: bool, supported: bool) -> Checkout {
        Checkout { strategy, full, worktree, supported }
    }

    /// A JSON object from pairs: the crate is at the macro recursion limit, so a longer `json!` literal does not compile here.
    fn fields<const N: usize>(pairs: [(&str, Value); N]) -> Value {
        Value::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }

    #[test]
    fn a_checkout_reads_what_the_daemon_applies() {
        let mut reply = fields([("applied_clone", json!("worktree")), ("copy_on_write_supported", json!(true))]);
        reply["applied_copy_on_write"] = fields([("full", json!(false)), ("worktree", json!(true))]);
        assert_eq!(Checkout::from_json(&reply), Some(checkout(Strategy::Worktree, false, true, true)));
        assert_eq!(Checkout::from_json(&json!({ "applied_clone": "shallow" })), None);
    }

    #[test]
    fn a_save_sends_only_the_fields_that_changed() {
        let was = checkout(Strategy::Full, false, true, true);
        let same = was.draft();
        assert_eq!(changes(&was, &same), None);
        assert_eq!(changes(&was, &Draft { strategy: Strategy::Worktree, ..same }), Some(json!({ "clone": "worktree" })));
        assert_eq!(changes(&was, &Draft { full: true, ..same }), Some(json!({ "copy_on_write_full": true })));
        assert_eq!(changes(&was, &Draft { worktree: false, ..same }), Some(json!({ "copy_on_write_worktree": false })));
        assert_eq!(
            changes(&was, &Draft { strategy: Strategy::Worktree, full: true, worktree: false }),
            Some(fields([("clone", json!("worktree")), ("copy_on_write_full", json!(true)), ("copy_on_write_worktree", json!(false))]))
        );
    }

    #[test]
    fn a_machine_that_cannot_copy_on_write_offers_no_toggles_and_is_sent_no_such_field() {
        let was = checkout(Strategy::Full, false, false, false);
        assert_eq!(toggles(&Load::Ready(was.clone()), false), Toggles::Off(NOT_SUPPORTED));
        assert_eq!(changes(&was, &Draft { strategy: Strategy::Full, full: true, worktree: true }), None);
        assert_eq!(changes(&was, &Draft { strategy: Strategy::Worktree, full: true, worktree: true }), Some(json!({ "clone": "worktree" })));
        assert_eq!(toggles(&Load::Ready(checkout(Strategy::Full, false, false, true)), false), Toggles::Live);
        assert_eq!(toggles(&Load::Loading, false), Toggles::Off(WAITING));
        assert_eq!(toggles(&Load::Ready(checkout(Strategy::Full, false, false, true)), true), Toggles::Off(WAITING), "not while a save runs");
    }

    struct Fake {
        shown: Result<Checkout, String>,
        asked: Mutex<Vec<(String, String)>>,
        written: Arc<Mutex<Vec<Value>>>,
        refuse: Option<String>,
    }

    impl Backend for Fake {
        fn show(&self, remote: &str, machine: &str) -> Result<Checkout, String> {
            self.asked.lock().unwrap().push((remote.to_owned(), machine.to_owned()));
            self.shown.clone()
        }

        fn set(&self, _: &str, _: &str, changes: Value) -> Result<Checkout, String> {
            self.written.lock().unwrap().push(changes);
            match &self.refuse {
                Some(why) => Err(why.clone()),
                None => self.shown.clone(),
            }
        }
    }

    struct Host(Entity<RepoCheckout>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    fn open<'a>(cx: &'a mut TestAppContext, fake: Fake, machine: Option<&str>) -> (Entity<RepoCheckout>, &'a mut gpui::VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let machine = machine.map(str::to_owned);
        let backend: Arc<dyn Backend> = Arc::new(fake);
        let (host, cx) = cx.add_window_view(|window, cx| Host(cx.new(|cx| RepoCheckout::new(backend, "acme/app".into(), machine, window, cx))));
        cx.run_until_parked();
        let dialog = host.read_with(cx, |host, _| host.0.clone());
        (dialog, cx)
    }

    #[gpui::test]
    fn the_dialog_loads_the_machines_settings_and_saves_only_what_the_person_changed(cx: &mut TestAppContext) {
        let written = Arc::new(Mutex::new(Vec::new()));
        let fake = Fake { shown: Ok(checkout(Strategy::Full, false, false, true)), asked: Default::default(), written: written.clone(), refuse: None };
        let (dialog, cx) = open(cx, fake, Some("box"));
        dialog.read_with(cx, |d, _| {
            assert_eq!(d.load(), &Load::Ready(checkout(Strategy::Full, false, false, true)));
            assert_eq!(d.pending(), None, "nothing changed, so Save has nothing to send");
            assert_eq!(d.subtitle(), "acme/app on box");
        });
        dialog.update_in(cx, |d, window, cx| {
            d.save(window, cx);
            d.set_strategy(Strategy::Worktree, cx);
            d.set_worktree(true, cx);
            d.set_worktree(false, cx);
            d.set_full(true, cx);
            d.set_full(false, cx);
            d.set_worktree(true, cx);
            assert_eq!(d.pending(), Some(fields([("clone", json!("worktree")), ("copy_on_write_worktree", json!(true))])));
            d.save(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(*written.lock().unwrap(), vec![fields([("clone", json!("worktree")), ("copy_on_write_worktree", json!(true))])]);
    }

    #[gpui::test]
    fn a_refused_save_stays_in_the_dialog_and_a_failed_read_offers_nothing_to_save(cx: &mut TestAppContext) {
        let written = Arc::new(Mutex::new(Vec::new()));
        let fake = Fake { shown: Ok(checkout(Strategy::Full, false, false, false)), asked: Default::default(), written: written.clone(), refuse: Some("daemon.json is read-only".into()) };
        let (dialog, cx) = open(cx, fake, None);
        dialog.update_in(cx, |d, window, cx| {
            d.set_full(true, cx);
            assert_eq!(d.pending(), None, "no toggles on a machine that cannot copy on write");
            d.set_strategy(Strategy::Worktree, cx);
            d.save(window, cx);
        });
        cx.run_until_parked();
        dialog.read_with(cx, |d, _| assert_eq!(d.error.as_deref(), Some("daemon.json is read-only")));
        assert_eq!(*written.lock().unwrap(), vec![json!({ "clone": "worktree" })]);
    }

    #[gpui::test]
    fn a_machine_that_does_not_answer_shows_the_strip_and_offers_nothing_to_save(cx: &mut TestAppContext) {
        let down = Fake { shown: Err("ssh: timed out".into()), asked: Default::default(), written: Default::default(), refuse: None };
        let (dialog, cx) = open(cx, down, Some("box"));
        dialog.update_in(cx, |d, window, cx| {
            d.set_strategy(Strategy::Worktree, cx);
            d.save(window, cx);
            assert_eq!(d.pending(), None);
            assert_eq!(d.load(), &Load::Failed("ssh: timed out".into()));
        });
        assert!(cx.debug_bounds("repo-checkout-strip").is_some(), "the strip says the machine did not answer");
    }
}
