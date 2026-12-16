//! Starts terminals off the UI thread. The core's `terminal.run` and the daemon's `session.open` answer when the program
//! runs, which takes long on a slow or unreachable machine, so a command asks, the window goes on, and the pane is placed
//! when the answer comes.

use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use core_client::{Core, types::RunSpec};
use gpui::*;
use serde_json::{Value, json};

use super::{AppWindow, DriveReply, QUITTING, Spawned, run_following_folder, session_open};

/// How long typing waits for the terminal it is meant for. After that the keys go where the focus is, and the new terminal
/// no longer takes it.
const TYPE_AHEAD: Duration = Duration::from_secs(1);

#[cfg(test)]
thread_local! {
    /// What the next starts wait for, in order, so a test decides which one answers first.
    pub(super) static START_GATES: std::cell::RefCell<std::collections::VecDeque<async_channel::Receiver<()>>> = const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

/// How long a quit waits for launchers that still start.
const QUIT_WAIT: Duration = Duration::from_secs(2);

fn end_terminals(core: &Core, addresses: &[String]) {
    for address in addresses {
        if let Err(e) = core.call("terminal.kill", json!({ "terminal": address })) {
            tracing::warn!("a terminal that started while Ktrlr quit may still run: {e:#}");
        }
    }
}

/// One terminal to start, with everything its machine needs, so it runs on any thread.
pub(super) enum Ask {
    Core {
        spec: RunSpec,
        follow: bool,
        /// What to say when the folder is not there, for a folder the person wrote down.
        no_folder: Option<String>,
    },
    Session {
        params: Value,
        on: Option<String>,
        /// Asked instead when the session has no such terminal.
        otherwise: Option<Value>,
    },
}

impl Ask {
    fn run(self, core: &Core) -> Result<Spawned, String> {
        match self {
            Ask::Core { mut spec, follow, no_folder } => {
                let folder = spec.cwd.take().unwrap_or_default();
                if let Some(error) = no_folder.filter(|_| !Path::new(&folder).is_dir()) {
                    return Err(error);
                }
                let on = spec.on.clone();
                let (address, folder) = run_following_folder(folder, follow, on.as_deref(), |cwd| {
                    spec.cwd = cwd;
                    match core.run(&spec) {
                        // An agent on a machine without `sh` (Windows): in its PowerShell instead.
                        Err(e) if on.is_some() && spec.argv.first().map(String::as_str) == Some("sh") && format!("{e:#}").contains("not found") => {
                            core.run(&RunSpec { argv: AppWindow::powershell_argv(&spec.argv), ..spec.clone() })
                        }
                        r => r,
                    }
                })
                .map_err(|e| format!("cannot start a terminal: {e:#}"))?;
                Ok(Spawned::Terminal(address, folder))
            }
            Ask::Session { params, on, otherwise } => {
                let opened = match (session_open(params), otherwise) {
                    // Only that answer says nothing runs. After another one, such as a timeout, the terminal may still start,
                    // and a second ask would leave two.
                    (Err(e), Some(params)) if e.data.kind == ktrlr_proto::ErrorKind::NotFound => session_open(params),
                    (r, _) => r,
                };
                let opened = opened.map_err(|e| format!("cannot start a terminal in the session: {}", e.message))?;
                let cwd = opened.pointer("/session/path").and_then(Value::as_str).unwrap_or_default().to_owned();
                if opened.get("conversation").is_some_and(|c| !c.is_null()) {
                    let agent = crate::sessions::agents::opened(&opened).ok_or("session.open answered no agent for the conversation")?;
                    return Ok(Spawned::Conversation { agent, cwd });
                }
                let on = on.as_deref();
                let address = opened["terminal"].as_str().map(|a| crate::mirror::qualify(crate::mirror::local(a, on), on)).ok_or("session.open answered no terminal")?;
                Ok(Spawned::Terminal(address, cwd))
            }
        }
    }

    fn machine(&self) -> Option<String> {
        match self {
            Ask::Core { spec, .. } => spec.on.clone(),
            Ask::Session { on, .. } => on.clone(),
        }
    }

    /// Whether the next start of the app puts its terminal back (`reconcile`), which goes by the space in its labels.
    fn comes_back(&self) -> bool {
        match self {
            Ask::Core { spec, .. } => spec.labels.contains_key("ktrlr.space"),
            Ask::Session { .. } => true,
        }
    }

    fn is_agent(&self) -> bool {
        matches!(self, Ask::Session { params, .. } if params["agent"].is_string())
    }
}

/// What the person looks at: space, tab and pane.
type Spot = (Option<String>, Option<String>, Option<String>);

/// Terminals asked for whose pane is not placed yet.
pub(super) struct Starting {
    /// The tab their labels name: the window must not adopt them into it before they are placed.
    pub(super) tab: String,
    on: Option<String>,
    from: Spot,
    /// A start asked for later took the screen, so this one leaves it there.
    overtaken: bool,
    /// The terminals that started and do not come back with the next start of the app: quitting ends them.
    lost_on_quit: Receiver<Vec<String>>,
    /// The person's keys since, for the new terminal.
    typed: Option<TypedAhead>,
}

struct TypedAhead {
    since: Instant,
    keys: Vec<Keystroke>,
    /// What had the keyboard at the start, such as the palette or a message box.
    focus: Option<FocusHandle>,
    /// Keys went elsewhere: after `TYPE_AHEAD`, or to something the person opened meanwhile.
    over: bool,
    _keys: Subscription,
}

/// Puts what started into the layout. An error ends the terminals no pane shows.
type Place = Box<dyn FnOnce(&mut AppWindow, Vec<Result<Spawned, String>>, &mut Window, &mut Context<AppWindow>) -> Result<Value, String>>;

/// Keys a terminal takes as typing. The app's own shortcuts (Cmd, Ctrl+Shift, or Alt with no character of its own) keep working meanwhile.
fn is_typing(key: &Keystroke) -> bool {
    let m = &key.modifiers;
    !(m.platform || m.control && m.shift || m.alt && key.key_char.is_none())
}

impl AppWindow {
    /// Asks for terminals and places them once they run. `tab` is the tab their labels name. The answer is only that they
    /// start: `answer_start` sends what `place` made to a caller that waits.
    pub(super) fn start_terminals(
        &mut self,
        tab: &str,
        asks: Vec<Ask>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        place: impl FnOnce(&mut AppWindow, Vec<Result<Spawned, String>>, &mut Window, &mut Context<AppWindow>) -> Result<Value, String> + 'static,
    ) -> Value {
        self.last_start += 1;
        let start = self.last_start;
        let typed = (focus && self.run_by_person && !asks.iter().any(Ask::is_agent)).then(|| self.hold_typing(start, window, cx));
        let on = asks.iter().find_map(Ask::machine);
        let (send_lost, lost_on_quit) = std::sync::mpsc::channel();
        self.starting.insert(start, Starting { tab: tab.to_owned(), on, from: self.spot(), overtaken: false, lost_on_quit, typed });
        self.begun = Some(start);
        let core = self.core.clone();
        #[cfg(test)]
        let gate = START_GATES.with_borrow_mut(std::collections::VecDeque::pop_front);
        let work = cx.background_executor().spawn(async move {
            #[cfg(test)]
            if let Some(gate) = gate {
                let _ = gate.recv().await;
            }
            let mut lost = Vec::new();
            let mut started = Vec::with_capacity(asks.len());
            for ask in asks {
                let comes_back = ask.comes_back();
                let result = ask.run(&core);
                if let Ok(Spawned::Terminal(address, _)) = &result
                    && !comes_back
                {
                    lost.push(address.clone());
                }
                started.push(result);
            }
            if QUITTING.load(std::sync::atomic::Ordering::SeqCst) {
                end_terminals(&core, &lost);
                lost.clear();
            }
            let _ = send_lost.send(lost);
            started
        });
        let place: Place = Box::new(place);
        cx.spawn_in(window, async move |this, cx| {
            let started = work.await;
            let _ = this.update_in(cx, |this, window, cx| this.finish_start(start, started, place, window, cx));
        })
        .detach();
        json!({ "starting": true })
    }

    /// Answers `reply` with what the command that just ran made: at once, or once its terminals are placed.
    pub(super) fn answer_start(&mut self, result: Result<Value, String>, reply: DriveReply) {
        match self.begun.take() {
            Some(start) => {
                self.start_replies.insert(start, reply);
            }
            None => reply(result),
        }
    }

    /// Whether a terminal with this tab label belongs to a start that places it itself.
    pub(super) fn is_starting_in(&self, tab: Option<&str>) -> bool {
        tab.is_some_and(|tab| self.starting.values().any(|s| s.tab == tab))
    }

    fn spot(&self) -> Spot {
        (self.model.active.clone(), self.model.active_tab().map(|t| t.id.clone()), self.model.focused_pane())
    }

    fn finish_start(&mut self, start: u64, started: Vec<Result<Spawned, String>>, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        // Quitting took it (`quit_starts`).
        let Some(asked) = self.starting.remove(&start) else { return };
        let reply = self.start_replies.remove(&start);
        let addresses: Vec<String> = started.iter().filter_map(|s| if let Ok(Spawned::Terminal(address, _)) = s { Some(address.clone()) } else { None }).collect();
        for terminal in &started {
            if let Ok(Spawned::Terminal(address, cwd)) = terminal {
                self.born.borrow_mut().insert(address.clone(), Instant::now());
                // Follow the launch folder until the first live folder report arrives.
                if !cwd.is_empty() {
                    self.cwds.insert(address.clone(), cwd.clone());
                }
            }
        }
        let before = self.spot();
        let moved = asked.overtaken || before != asked.from || asked.typed.as_ref().is_some_and(|t| t.over);
        self.begun = None;
        let result = self.require_document(asked.on.as_deref()).and_then(|()| place(self, started, window, cx));
        if moved {
            self.go_back(&before);
        } else {
            let now = self.spot();
            let took_screen = now != before;
            if took_screen && result.is_ok() {
                self.screen_start = self.screen_start.max(start);
            }
            for (id, other) in self.starting.iter_mut().filter(|(_, s)| s.from == before) {
                other.from = now.clone();
                other.overtaken |= took_screen && *id < start;
            }
        }
        if result.is_err() {
            let unplaced: Vec<String> = addresses.iter().filter(|a| self.model.pane_of(a).is_none()).cloned().collect();
            self.kill(unplaced, cx);
        }
        self.sync_pane_views(window, cx);
        self.sync(window, cx);
        self.flush_documents(false, window, cx);
        // Also when it opened off the screen: they were typed for this terminal.
        let mut typed = asked.typed.filter(|t| !t.keys.is_empty());
        if let Some(term) = addresses.last().and_then(|a| self.terms.values().find(|t| t.address == *a))
            && let Some(typed) = typed.take()
        {
            term.view.update(cx, |view, cx| view.type_keys(typed.keys, cx));
        }
        cx.notify();
        if let Some(next) = self.begun.take() {
            if let Some(typed) = typed {
                let hold = self.hold_typing(next, window, cx);
                if let Some(next) = self.starting.get_mut(&next) {
                    next.typed = Some(TypedAhead { _keys: hold._keys, ..typed });
                }
            }
            if let Some(reply) = reply {
                self.start_replies.insert(next, reply);
            }
            return;
        }
        match (reply, &result) {
            (Some(reply), _) => reply(result),
            (None, Err(e)) => {
                let lost = if typed.is_some() { ". What you typed for it was not sent." } else { "" };
                self.command_error("terminal.start", &format!("{}{lost}", e.trim_end_matches('.')), window, cx);
            }
            (None, Ok(_)) => {}
        }
    }

    /// Shows the layout `name`, asked for when `last_start` was `asked_after`. Its file can answer after a terminal asked for
    /// later: that one keeps the screen, or still takes it when it runs.
    pub(super) fn switch_to_late_layout(&mut self, name: &str, asked_after: u64, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.spot();
        self.switch_layout(Some(name), window, cx);
        if self.screen_start > asked_after {
            self.empty_session = None;
            self.go_back(&before);
            self.sync(window, cx);
        }
        let (now, focus) = (self.spot(), window.focused(cx));
        for (_, newer) in self.starting.range_mut(asked_after + 1..).filter(|(_, s)| s.from == before) {
            newer.from = now.clone();
            if let Some(typed) = &mut newer.typed {
                typed.focus = focus.clone();
            }
            // The page must not open its first item under the terminal that is about to show.
            self.first_item_for = None;
        }
    }

    /// Settles what still starts before the app goes. A tab's or a session's terminal shows when the app starts next. One that
    /// does not come back, such as a launcher's, ends: now when it runs, or on its own thread once it does.
    pub(super) fn quit_starts(&mut self) {
        let deadline = Instant::now() + QUIT_WAIT;
        for (start, asked) in std::mem::take(&mut self.starting) {
            if let Some(reply) = self.start_replies.remove(&start) {
                reply(Err("Ktrlr quit before the terminal started".into()));
            }
            if asked.tab.starts_with(super::LAUNCHER_OVERLAY)
                && let Ok(lost) = asked.lost_on_quit.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                && !lost.is_empty()
            {
                let (core, (ended, wait)) = (self.core.clone(), std::sync::mpsc::channel::<()>());
                std::thread::spawn(move || {
                    end_terminals(&core, &lost);
                    drop(ended);
                });
                let _ = wait.recv_timeout(deadline.saturating_duration_since(Instant::now()));
            }
        }
    }

    /// Back to what the person went to while a terminal started: it opens where it belongs and does not take the screen.
    fn go_back(&mut self, (space, tab, pane): &Spot) {
        if let Some(tab) = tab {
            self.model.select_tab(tab);
        }
        if let Some(pane) = pane {
            self.model.focus_pane(pane);
        }
        // None is a page that shows nothing yet. A space that closed meanwhile leaves what shows.
        if space.as_ref().is_none_or(|s| self.model.space(s).is_some()) {
            self.model.active = space.clone();
        }
    }

    fn hold_typing(&mut self, start: u64, window: &Window, cx: &mut Context<Self>) -> TypedAhead {
        let this = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if !is_typing(&event.keystroke) {
                return;
            }
            let focus = window.focused(cx);
            let held = this.update(cx, |this, cx| {
                // The newest start has the keys: two new tabs in a row end on the second.
                if this.starting.iter().rev().find(|(_, s)| s.typed.is_some()).is_none_or(|(id, _)| *id != start) {
                    return false;
                }
                let in_terminal = this.focused_terminal(window, cx).is_some();
                let Some(typed) = this.starting.get_mut(&start).and_then(|s| s.typed.as_mut()) else { return false };
                let elsewhere = focus.is_some() && focus != typed.focus && !in_terminal;
                typed.over |= elsewhere || typed.since.elapsed() > TYPE_AHEAD;
                if !typed.over {
                    typed.keys.push(event.keystroke.clone());
                }
                !typed.over
            });
            if held.unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        TypedAhead { since: Instant::now(), keys: Vec::new(), focus: window.focused(cx), over: false, _keys: keys }
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's own `test` macro would come with it.
    use super::{Ask, Core};
    use crate::window::{SESSION_OPEN_ERRORS, SESSION_OPENS};
    use ktrlr_proto::{ErrorKind, RpcError};
    use serde_json::json;

    #[test]
    fn another_terminal_is_asked_for_only_when_the_first_surely_does_not_run() {
        let asked = |error: ErrorKind| {
            SESSION_OPENS.with_borrow_mut(Vec::clear);
            SESSION_OPEN_ERRORS.with_borrow_mut(|e| e.push(RpcError::new(error, "no")));
            let ask = Ask::Session { params: json!({ "session": "s-1", "terminal": "logs" }), on: None, otherwise: Some(json!({ "session": "s-1", "terminal": "shell" })) };
            let opened = ask.run(&Core::offline()).is_ok();
            (opened, SESSION_OPENS.with_borrow(|o| o.iter().map(|p| p["terminal"].as_str().unwrap().to_owned()).collect::<Vec<_>>()))
        };
        assert_eq!(asked(ErrorKind::NotFound), (true, vec!["logs".to_owned(), "shell".to_owned()]));
        assert_eq!(asked(ErrorKind::Unavailable), (false, vec!["logs".to_owned()]), "it may have started and only the answer is late");
    }
}
