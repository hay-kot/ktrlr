//! The daemon's way to herdr-core: the terminals of this machine. Core ops
//! (`terminal.*`) pass straight through; the sessions layer builds on the
//! same seam. Tests put a fake behind [`Terminals`].

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use core_client::types::{KeysResult, Labels, ReadResult, RunSpec, SendOptions, SendResult, Terminal};
use core_client::watch::{Change, Filter, Watch};
use core_client::{ConnectOptions, Core, NoReply, PaintEnd};
use ktrlr_ops::agent::terminals::{HC_TIMEOUT_DEFAULT_S, TERMINAL_COMMANDS, TerminalHc, TerminalHcIn, TerminalHcOut};
use ktrlr_ops::core::terminals::{SendText, SentOut, TerminalInfo, TerminalKeys, TerminalList, TerminalListOut, TerminalRead, TerminalReadOut, TerminalReport, TerminalSend, split_label};
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::screen::Screen;

use crate::Router;

/// A stream of terminal changes, the first one a snapshot.
pub trait ChangeStream: Send {
    /// Waits for at least one change. `Change::Closed` ends the stream.
    fn next(&mut self) -> Vec<Change>;
}

impl ChangeStream for Watch {
    fn next(&mut self) -> Vec<Change> {
        self.next_blocking()
    }
}

/// The calls the daemon makes on its machine's core.
pub trait Terminals: Send + Sync {
    fn run(&self, spec: &RunSpec) -> Result<String, RpcError>;
    fn list(&self, labels: &Labels, all: bool) -> Result<Vec<Terminal>, RpcError>;
    fn read(&self, terminal: &str, lines: usize) -> Result<ReadResult, RpcError>;
    fn send(&self, terminal: &str, text: &str, options: &SendOptions) -> Result<SendResult, RpcError>;
    fn keys(&self, terminal: &str, keys: &[&str]) -> Result<KeysResult, RpcError>;
    fn kill(&self, terminal: &str) -> Result<(), RpcError>;
    /// Sets labels on a terminal; an empty value removes the label.
    fn label(&self, terminal: &str, labels: &Labels) -> Result<(), RpcError>;
    fn watch(&self) -> Result<Box<dyn ChangeStream>, RpcError>;
    /// The screen with its dim cells known where the core can paint it, else as plain text.
    fn screen(&self, terminal: &str) -> Result<Screen, RpcError> {
        Ok(Screen::plain(&self.read(terminal, 0)?.text))
    }
    /// `screen`, and where its time went.
    fn screen_timed(&self, terminal: &str) -> (Result<Screen, RpcError>, ScreenSteps) {
        let started = Instant::now();
        let screen = self.screen(terminal);
        (screen, ScreenSteps { total: started.elapsed(), ..ScreenSteps::default() })
    }
    /// One terminal, live or finished. `box/t7` reaches another machine's core.
    fn get(&self, terminal: &str) -> Result<Terminal, RpcError> {
        self.list(&Labels::new(), true)?.into_iter().find(|t| t.address == terminal).ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no terminal {terminal}")))
    }
}

/// `KTRLR_HC`, else the core the app installs under the home folder.
pub(crate) fn pinned_hc() -> PathBuf {
    std::env::var_os("KTRLR_HC").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| {
        let home = std::env::home_dir().unwrap_or_else(|| "/".into());
        // The app installs `hc.exe` on Windows (src/core_bin.rs), and a full path gets no `.exe` added there.
        core_client::pin::pinned_dir(&home).join(format!("hc{}", std::env::consts::EXE_SUFFIX))
    })
}

/// `hc connect` of the pinned herdr-core, in the app's core session: what `ktrl core stdio` runs for a client on another machine.
pub fn core_connect_command() -> Command {
    let mut command = Command::new(pinned_hc());
    command.arg("connect").env("HC_SESSION", core_client::pin::session_name());
    command
}

type Connect = Box<dyn Fn() -> Result<Arc<Core>, RpcError> + Send + Sync>;

/// The pinned herdr-core, in the app's core session (`HC_SESSION`, from
/// `KTRLR_HC_SESSION` or `ktrlr`), connected on first use and again after a loss.
///
/// The core answers one connection's calls in order, so a call it holds blocks
/// every call behind it. Sends can be held (a turn to wait for, a person's unsent
/// draft), so each send gets a connection of its own, as `hc send` does; the
/// other calls share one.
pub struct CoreLink {
    connect: Connect,
    core: Mutex<Option<Arc<Core>>>,
}

impl CoreLink {
    /// `KTRLR_HC`, else the core the app installs under the home folder.
    pub fn pinned() -> Self {
        let hc = pinned_hc();
        CoreLink::connecting(move || {
            let mut command = Command::new(&hc);
            command.env("HC_SESSION", core_client::pin::session_name());
            let options = ConnectOptions { hello_timeout: Some(Duration::from_secs(15)) };
            Core::connect(command, options).map_err(|e| {
                RpcError::new(ErrorKind::Unavailable, format!("cannot reach herdr-core at {}: {e:#}", hc.display()))
                    .hint("start the ktrlr app once to install herdr-core, or set KTRLR_HC to an hc binary")
            })
        })
    }

    /// A link to no core: every call answers that the core is unavailable.
    #[cfg(test)]
    pub(crate) fn unreachable() -> Self {
        CoreLink::connecting(|| Err(RpcError::new(ErrorKind::Unavailable, "a unit test has no herdr-core")))
    }

    fn connecting(connect: impl Fn() -> Result<Arc<Core>, RpcError> + Send + Sync + 'static) -> Self {
        CoreLink { connect: Box::new(connect), core: Mutex::new(None) }
    }

    fn core(&self) -> Result<Arc<Core>, RpcError> {
        let mut slot = crate::lock(&self.core);
        if let Some(core) = slot.as_ref().filter(|core| !core.is_closed()) {
            return Ok(core.clone());
        }
        let core = (self.connect)()?;
        *slot = Some(core.clone());
        Ok(core)
    }

    /// Whether a read of this terminal's history would scroll the program in it. A terminal that shows nothing in time
    /// counts as one: a wrong yes costs the reader some history, a wrong no costs a person their keyboard. A terminal
    /// that cannot be painted has ended, and nothing runs there to scroll.
    fn scrolls_to_read(&self, terminal: &str) -> Result<bool, RpcError> {
        let core = self.core()?;
        Ok(match core.paint(terminal, PAINT_QUIET, PAINT_BUSY, PAINT_LIMIT) {
            // A paint also closes when the connection drops, and the program can outlive that.
            Ok(paint) if paint.ended == PaintEnd::Closed => core.is_closed(),
            Ok(paint) => paint.bytes.is_empty() || paint.full_screen(),
            Err(e) => e.is::<NoReply>() || core.is_closed(),
        })
    }

    /// Runs `f` on the core. A failure with no error kind from the core means
    /// the connection broke, so the next call connects again.
    fn with<T>(&self, f: impl FnOnce(&Core) -> anyhow::Result<T>) -> Result<T, RpcError> {
        let core = self.core()?;
        f(&core).map_err(|e| {
            let error = core_error(&e);
            if core_client::error_kind(&e).is_none() {
                crate::lock(&self.core).take();
            }
            error
        })
    }
}

/// A failed send. With no reply the text may still arrive, so the hint says to
/// look before sending again rather than to retry.
fn send_error(terminal: &str, e: &anyhow::Error) -> RpcError {
    let error = core_error(e);
    if !e.is::<core_client::NoReply>() {
        return error;
    }
    error.hint(format!(
        "the core held the send (a turn still running or an unsent draft in the box?); the text may still arrive, so read {terminal} before you send again: HC_SESSION={} hc read {terminal}",
        core_client::pin::session_name().to_string_lossy()
    ))
}

/// A core failure on the wire, keeping the core's kind where there is one.
fn core_error(e: &anyhow::Error) -> RpcError {
    let kind = match core_client::error_kind(e) {
        Some("not_found") => ErrorKind::NotFound,
        Some("conflict" | "status_mismatch" | "blocked") => ErrorKind::Conflict,
        Some("invalid" | "invalid_params") => ErrorKind::Invalid,
        Some("unavailable") | None => ErrorKind::Unavailable,
        Some(_) => ErrorKind::Internal,
    };
    RpcError::new(kind, format!("herdr-core: {e:#}"))
}

impl Terminals for CoreLink {
    fn run(&self, spec: &RunSpec) -> Result<String, RpcError> {
        self.with(|core| core.run(spec))
    }

    fn list(&self, labels: &Labels, all: bool) -> Result<Vec<Terminal>, RpcError> {
        self.with(|core| core.list(labels, all))
    }

    /// The core reads the history of a full-screen program by scrolling it, and holds the terminal's keyboard meanwhile:
    /// a key typed there showed 1 to 4 s late (t-oprorfs4). So such a program answers its screen only.
    fn read(&self, terminal: &str, lines: usize) -> Result<ReadResult, RpcError> {
        if lines > 0 && self.scrolls_to_read(terminal)? {
            let screen = self.with(|core| core.read(terminal, 0))?;
            return Ok(ReadResult { complete: false, ..screen });
        }
        self.with(|core| core.read(terminal, lines))
    }

    fn send(&self, terminal: &str, text: &str, options: &SendOptions) -> Result<SendResult, RpcError> {
        let core = (self.connect)()?;
        core.send_text(terminal, text, options).map_err(|e| send_error(terminal, &e))
    }

    fn keys(&self, terminal: &str, keys: &[&str]) -> Result<KeysResult, RpcError> {
        self.with(|core| core.keys(terminal, keys))
    }

    fn screen(&self, terminal: &str) -> Result<Screen, RpcError> {
        self.screen_timed(terminal).0
    }

    fn screen_timed(&self, terminal: &str) -> (Result<Screen, RpcError>, ScreenSteps) {
        let started = Instant::now();
        let mut steps = ScreenSteps::default();
        let core = match self.core() {
            Ok(core) => core,
            Err(e) => return (Err(e), ScreenSteps { total: started.elapsed(), ..steps }),
        };
        // Not through `with`: a paint that fails says nothing about the connection, and the plain read below finds out.
        match core.paint(terminal, PAINT_QUIET, PAINT_BUSY, PAINT_LIMIT) {
            Ok(paint) => {
                steps.attach = Some(paint.attach);
                steps.wait = Some(paint.wait);
                steps.ended = paint.ended.as_str();
                if !paint.bytes.is_empty() {
                    steps.total = started.elapsed();
                    return (Ok(Screen::from_paint(&paint.bytes, paint.cols, paint.rows)), steps);
                }
                tracing::debug!(%terminal, "no paint before the limit, reading plain text");
            }
            Err(e) => {
                steps.ended = "failed";
                tracing::debug!(%terminal, "no styled paint, reading plain text: {e:#}");
            }
        }
        let read_at = Instant::now();
        let screen = self.read(terminal, 0).map(|read| Screen::plain(&read.text));
        steps.plain_read = Some(read_at.elapsed());
        steps.total = started.elapsed();
        (screen, steps)
    }

    fn kill(&self, terminal: &str) -> Result<(), RpcError> {
        self.with(|core| core.kill(terminal))
    }

    fn label(&self, terminal: &str, labels: &Labels) -> Result<(), RpcError> {
        self.with(|core| core.call("terminal.label", serde_json::json!({ "terminal": terminal, "labels": labels })).map(drop))
    }

    fn get(&self, terminal: &str) -> Result<Terminal, RpcError> {
        self.with(|core| Ok(serde_json::from_value(core.call("terminal.get", serde_json::json!({ "terminal": terminal }))?)?))
    }

    fn watch(&self) -> Result<Box<dyn ChangeStream>, RpcError> {
        let core = self.core()?;
        match core.watch(&Filter::default()) {
            Ok(watch) => Ok(Box::new(watch)),
            Err(e) => {
                crate::lock(&self.core).take();
                Err(core_error(&e))
            }
        }
    }
}

pub(crate) const DEFAULT_LINES: usize = 200;

/// A read of an agent's terminal this slow has a line in the log, to hold against a key that showed late there: herdr-core
/// can keep a terminal's keyboard for as long as it reads it (t-oprorfs4).
pub(crate) const SLOW_AGENT_READ: Duration = Duration::from_millis(250);

/// The line of a slow `terminal.read` or `hc read` of an agent's terminal. `session.read` has its own, with its steps.
fn log_slow_agent_read(inner: &crate::Inner, op: &str, caller: Option<&crate::Caller>, terminal: &str, took: Duration) {
    if slow_agent_read(took, || inner.terminals.get(terminal)) {
        let caller = caller.map_or("-", |c| c.id.as_str());
        tracing::info!(%terminal, caller, took_ms = took.as_millis() as u64, "{op} of an agent");
    }
}

/// Where the time of one `Terminals::screen` went, for the slow-read line. A step that did not run stays None.
#[derive(Debug, Clone, Default)]
pub struct ScreenSteps {
    pub total: Duration,
    /// The core's answer to the paint's attach.
    pub attach: Option<Duration>,
    /// The paint's wait for the core's frames to go quiet.
    pub wait: Option<Duration>,
    /// How the paint ended (`core_client::PaintEnd`), "failed" for a paint that got no attach, "" for no paint.
    pub ended: &'static str,
    /// The plain read after a paint that failed or got no frame.
    pub plain_read: Option<Duration>,
}

/// The core sends a paint as soon as the attach answers, in one or a few frames.
const PAINT_QUIET: Duration = Duration::from_millis(40);
/// A paint of a program that never pauses for PAINT_QUIET ends this long after its first frame. It used to wait the
/// whole PAINT_LIMIT, so every `session.read` of an agent with a spinner took 2 s (t-hwy9pclj).
const PAINT_BUSY: Duration = Duration::from_millis(250);
/// How long a paint waits for its first frame.
const PAINT_LIMIT: Duration = Duration::from_secs(2);

pub(crate) fn info(t: &Terminal) -> TerminalInfo {
    TerminalInfo {
        address: t.address.clone(),
        machine: sessions::machine_of(&t.address).to_owned(),
        state: t.state.clone(),
        cwd: t.cwd.clone(),
        argv: t.argv.clone(),
        labels: t.labels.clone(),
        report: t.status.as_ref().map(|s| TerminalReport { state: s.state.clone(), app: s.app.clone(), kind: s.kind.clone(), msg: s.msg.clone() }),
        turn: t.turn,
        exit_code: t.exit_code,
    }
}

/// Notes that this daemon types into the terminal at `address`, before it does: the program may work because of that.
pub(crate) fn note_typed(state: &mut crate::State, address: &str) {
    state.typed_at.insert(address.to_owned(), Instant::now());
}

/// The options go to the core unchanged: it pastes, presses Enter, waits on a person's unsent draft and checks `if`.
pub(crate) fn send_text(terminals: &dyn Terminals, address: &str, text: &str, options: &SendText) -> Result<SendResult, RpcError> {
    terminals.send(address, text, &SendOptions { force: options.force, only_if: options.only_if.clone(), wait: options.wait, timeout: options.timeout })
}

/// [`send_text`] for a call with nothing left to do after it. Core has the request at once; the rest waits, for a person's draft
/// or for the agent, and a daemon that stops does not wait with it. A caller that records the send must not use this.
pub(crate) fn send_text_last(terminals: &dyn Terminals, address: &str, text: &str, options: &SendText) -> Result<SendResult, RpcError> {
    crate::server::waiting(|| send_text(terminals, address, text, options))
}

/// Shells whose prompt can stand in an agent's terminal after the agent ends: the launch line's `exec "$0" -li`, a shell
/// that core starts in place of a lost program, or the shell a suspended agent leaves in front.
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "fish", "nu", "tcsh", "csh", "pwsh", "xonsh", "elvish"];

/// Whether `name`, a program's name as the OS has it, is a shell's.
pub(crate) fn is_shell(name: &str) -> bool {
    SHELLS.contains(&name.strip_prefix('-').unwrap_or(name))
}

/// The name and pid of the program in front of terminal `t`, as its core reports them.
pub(crate) fn foreground(t: &Terminal) -> Option<(String, u32)> {
    let foreground = t.extra.get("foreground")?;
    let name = foreground.get("name")?.as_str()?.to_owned();
    let pid = foreground.get("pid")?.as_u64().and_then(|pid| u32::try_from(pid).ok())?;
    Some((name, pid))
}

/// The name of the shell core shows in front of terminal `t` at its prompt: a known shell given only flags. A launch line that still
/// loads runs as `zsh -lic <line>`, and an agent that is a shell script as `bash <script>`, so neither counts. None when core reports no
/// foreground.
pub(crate) fn shell_in_front(t: &Terminal) -> Option<String> {
    let foreground = t.extra.get("foreground")?;
    let name = foreground.get("name")?.as_str()?;
    let name = name.strip_prefix('-').unwrap_or(name);
    if !is_shell(name) {
        return None;
    }
    let argv = foreground.get("argv").and_then(serde_json::Value::as_array);
    let words = argv.into_iter().flatten().skip(1).filter_map(serde_json::Value::as_str);
    let at_prompt = words.into_iter().all(|word| word.starts_with('-') && !runs_a_command(word));
    at_prompt.then(|| name.to_owned())
}

/// [`shell_in_front`] when that shell is the terminal's own process: the launch line's `exec "$0" -li` or the shell core starts in place
/// of a lost program (both seen on core 0.1.23). Only then did the agent end. A shell the agent or an rc file starts runs in front as a
/// child, and the agent lives on behind it. None when core gives no pid for either.
pub(crate) fn own_shell_in_front(t: &Terminal) -> Option<String> {
    let own = t.extra.get("pid").and_then(serde_json::Value::as_u64)?;
    let front = t.extra.get("foreground")?.get("pid").and_then(serde_json::Value::as_u64)?;
    if own != front {
        return None;
    }
    shell_in_front(t)
}

/// A shell flag that gives the shell a command line: `-c` alone or in a group (`-lic`), and the long forms of fish, nu and PowerShell.
fn runs_a_command(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(lower.as_str(), "--command" | "--commands" | "-command" | "-encodedcommand") || (!lower.starts_with("--") && lower.len() <= 5 && lower.contains('c'))
}

/// Refuses to type a message for the agent of agent terminal `t` when a shell prompt stands in its place: the shell
/// would run the message as a command. Other terminals pass.
pub(crate) fn refuse_shell(t: &Terminal, session: &str) -> Result<(), RpcError> {
    if t.labels.get(sessions::view::ROLE_LABEL).is_none_or(|role| role != sessions::view::Role::Agent.as_str()) {
        return Ok(());
    }
    let Some(shell) = shell_in_front(t) else { return Ok(()) };
    let agent = t.labels.get(sessions::view::TERMINAL_LABEL).map_or("the agent", String::as_str);
    Err(RpcError::new(ErrorKind::Conflict, format!("{agent} of session {session} no longer runs in terminal {}: it shows a {shell} prompt, so nothing was typed", t.address))
        .hint(format!("an agent that exited or crashed closes, and ktrl session open {session} agent brings it back on its conversation; one suspended with ctrl+z stays stopped behind that shell")))
}

/// [`refuse_shell`] on core's current record of `address`. A record core cannot give leaves the send to fail on its own.
pub(crate) fn refuse_shell_at(terminals: &dyn Terminals, address: &str, session: &str) -> Result<(), RpcError> {
    terminals.get(address).map_or(Ok(()), |t| refuse_shell(&t, session))
}

/// The status people see: blocked, working, done or idle; None when the program never reported.
pub(crate) fn shown(t: &Terminal) -> Option<String> {
    let seen = t.labels.get(sessions::view::SEEN_LABEL).and_then(|s| s.parse().ok());
    t.status.as_ref().map(|s| sessions::view::shown_status(&s.state, t.turn, seen).to_owned())
}

pub(crate) fn sent(address: &str, turn: u64, status: Option<String>) -> SentOut {
    SentOut { address: address.to_owned(), turn, status }
}

pub fn terminal_handlers(router: &mut Router) {
    router.bind_free::<TerminalList>(|inner, _, input| {
        let labels: Labels = input.labels.iter().filter_map(|l| split_label(l)).map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        let terminals = inner.terminals.list(&labels, input.all)?;
        Ok(TerminalListOut { terminals: terminals.iter().map(info).collect() })
    });

    router.bind_free::<TerminalRead>(|inner, caller, input| {
        let started = Instant::now();
        let read = inner.terminals.read(&input.terminal, input.lines.unwrap_or(DEFAULT_LINES))?;
        log_slow_agent_read(inner, "terminal.read", caller, &input.terminal, started.elapsed());
        Ok(TerminalReadOut { address: input.terminal, text: read.text, complete: read.complete })
    });

    router.bind_free::<TerminalSend>(|inner, _, input| {
        note_typed(&mut inner.state(), &input.terminal);
        let result = send_text_last(inner.terminals.as_ref(), &input.terminal, &input.text, &input.options)?;
        Ok(sent(&input.terminal, result.turn, result.status))
    });

    router.bind_free::<TerminalKeys>(|inner, _, input| {
        let keys: Vec<&str> = input.keys.iter().map(String::as_str).collect();
        note_typed(&mut inner.state(), &input.terminal);
        let result = inner.terminals.keys(&input.terminal, &keys)?;
        Ok(sent(&input.terminal, result.turn, result.status))
    });

    router.bind_free::<TerminalHc>(|inner, caller, input| run_hc(inner, caller, &input));
}

/// The arguments for `hc`: `args` as given, with `terminal` right after the command name when the command takes one.
/// Flags before the command name (`--json`) stay in front.
pub(crate) fn hc_argv(args: &[String], terminal: Option<&str>) -> Vec<String> {
    let mut argv = args.to_vec();
    if let (Some(terminal), Some(at)) = (terminal, terminal_command(args)) {
        argv.insert(at + 1, terminal.to_owned());
    }
    argv
}

/// Where in `args` the command name is, when it is a command that takes a terminal.
fn terminal_command(args: &[String]) -> Option<usize> {
    args.iter().position(|a| !a.starts_with('-')).filter(|at| TERMINAL_COMMANDS.contains(&args[*at].as_str()))
}

/// Runs the hc command in this machine's core session and answers what it did. The daemon adds no check and no reading of the output:
/// a failing hc is an answer with its `code`, so the caller sees what hc itself said.
fn run_hc(inner: &Arc<crate::Inner>, caller: Option<&crate::Caller>, input: &TerminalHcIn) -> Result<TerminalHcOut, RpcError> {
    let catalog = inner.machines.catalog().ok_or_else(|| RpcError::new(ErrorKind::Unavailable, "this daemon has no herdr-core to run hc"))?;
    let terminal = match &input.session {
        Some(session) if terminal_command(&input.args).is_some() => {
            let (terminal, _) = crate::agent_address::terminal_target(inner, caller, session, input.agent.as_deref(), input.terminal.as_deref())?;
            Some(crate::agent_sessions::target(inner, session, terminal.as_deref())?.2)
        }
        // `ls` on a session with several agents needs no name, but the session must still exist.
        Some(session) => {
            crate::agent_sessions::resolve(&inner.state(), session)?;
            None
        }
        None => input.terminal.clone(),
    };
    let argv = hc_argv(&input.args, terminal.as_deref());
    let timeout = Duration::from_secs_f64(input.timeout.unwrap_or(HC_TIMEOUT_DEFAULT_S));
    let args: Vec<&str> = argv.iter().map(String::as_str).collect();
    let started = Instant::now();
    // hc is a process of its own: what it does goes on when the daemon stops.
    let output = crate::server::waiting(|| catalog.hc(&args, None, timeout)).map_err(|e| {
        let error = RpcError::new(ErrorKind::Unavailable, format!("cannot run hc: {e}"));
        // The daemon kills hc at the deadline, after hc may have acted.
        if e.kind() == std::io::ErrorKind::TimedOut { error.hint("hc was stopped when it ran too long and may have acted: look at the terminal before you run it again") } else { error }
    })?;
    if let Some(terminal) = &terminal
        && terminal_command(&input.args).is_some_and(|at| input.args[at] == "read")
    {
        log_slow_agent_read(inner, "hc read", caller, terminal, started.elapsed());
    }
    Ok(TerminalHcOut { machine: ktrlr_ops::core::machines::LOCAL.to_owned(), terminal, code: output.code, stdout: output.stdout, stderr: output.stderr })
}

/// Core is asked for the terminal only after a slow read.
fn slow_agent_read(took: Duration, terminal: impl FnOnce() -> Result<Terminal, RpcError>) -> bool {
    let is_agent = |t: &Terminal| t.labels.get(sessions::view::ROLE_LABEL).is_some_and(|role| role == sessions::view::Role::Agent.as_str());
    took >= SLOW_AGENT_READ && terminal().is_ok_and(|t| is_agent(&t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn only_a_slow_read_of_an_agents_terminal_has_a_line() {
        let with_role = |role: sessions::view::Role| Terminal { labels: Labels::from([(sessions::view::ROLE_LABEL.to_owned(), role.as_str().to_owned())]), ..Terminal::default() };
        assert!(slow_agent_read(SLOW_AGENT_READ, || Ok(with_role(sessions::view::Role::Agent))));
        assert!(!slow_agent_read(SLOW_AGENT_READ, || Ok(with_role(sessions::view::Role::Shell))));
        assert!(!slow_agent_read(SLOW_AGENT_READ, || Err(RpcError::new(ErrorKind::NotFound, "gone"))));
        assert!(!slow_agent_read(SLOW_AGENT_READ - Duration::from_millis(1), || panic!("a quick read asks core nothing")));
    }

    fn with_foreground(argv: &[&str]) -> Terminal {
        let name = std::path::Path::new(argv[0]).file_name().unwrap().to_str().unwrap();
        let mut t = Terminal { address: "t1".into(), ..Terminal::default() };
        t.extra.insert("foreground".into(), json!({"pid": 1, "name": name, "argv": argv, "cwd": "/"}));
        t
    }

    #[test]
    fn a_shell_counts_as_in_front_only_at_its_prompt() {
        let front = |argv: &[&str]| shell_in_front(&with_foreground(argv));
        assert_eq!(front(&["/bin/zsh", "-li"]).as_deref(), Some("zsh"), "the launch line's exec \"$0\" -li");
        assert_eq!(front(&["/bin/zsh", "-l"]).as_deref(), Some("zsh"), "the shell core starts for a lost program");
        assert_eq!(front(&["-bash"]).as_deref(), Some("bash"), "a login shell named by its argv0");
        assert_eq!(front(&["nu", "-i"]).as_deref(), Some("nu"));
        assert_eq!(front(&["/bin/zsh", "-lic", "claude; exec \"$0\" -li", "/bin/zsh"]), None, "the launch line still loads");
        assert_eq!(front(&["/bin/sh", "-c", "x"]), None);
        assert_eq!(front(&["fish", "--command", "x"]), None);
        assert_eq!(front(&["claude", "--resume", "x"]), None);
        assert_eq!(front(&["vim", "a.txt"]), None);
        assert_eq!(front(&["bash", "/home/me/bin/claude"]), None, "an agent that is a shell script");
        assert_eq!(front(&["pwsh", "-NoExit", "-Command", "claude"]), None);
        assert_eq!(front(&["pwsh", "-NoLogo"]).as_deref(), Some("pwsh"));
        assert_eq!(shell_in_front(&Terminal::default()), None, "no foreground: a terminal that starts, or an older core");
    }

    #[test]
    fn a_shell_in_front_is_the_terminals_own_only_with_its_pid() {
        let mut t = with_foreground(&["/bin/zsh", "-li"]);
        assert_eq!(own_shell_in_front(&t), None, "a record with no pid of its own");
        t.extra.insert("pid".into(), json!(1));
        assert_eq!(own_shell_in_front(&t).as_deref(), Some("zsh"));
        t.extra.insert("pid".into(), json!(2));
        assert_eq!(own_shell_in_front(&t), None, "a child shell of the agent");
        assert_eq!(shell_in_front(&t).as_deref(), Some("zsh"), "which still takes no message");
    }

    #[test]
    fn only_an_agent_terminal_refuses_a_message_for_its_shell() {
        let mut t = with_foreground(&["/bin/zsh", "-li"]);
        assert!(refuse_shell(&t, "s-1").is_ok(), "a shell terminal takes text");
        t.labels.insert(sessions::view::ROLE_LABEL.into(), sessions::view::Role::Agent.as_str().into());
        t.labels.insert(sessions::view::TERMINAL_LABEL.into(), "claude".into());
        let refused = refuse_shell(&t, "s-1").unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Conflict);
        assert_eq!(refused.message, "claude of session s-1 no longer runs in terminal t1: it shows a zsh prompt, so nothing was typed");
    }

    fn argv(args: &[&str], terminal: Option<&str>) -> Vec<String> {
        hc_argv(&args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>(), terminal)
    }

    #[test]
    fn the_terminal_goes_right_after_the_command_name_of_a_terminal_command() {
        for command in TERMINAL_COMMANDS {
            assert_eq!(argv(&[command, "x"], Some("t7")), [command, "t7", "x"], "{command}");
        }
        assert_eq!(argv(&["wait", "--output", "done"], Some("t7")), ["wait", "t7", "--output", "done"]);
        assert_eq!(argv(&["--json", "read", "--lines", "5"], Some("box/t7")), ["--json", "read", "box/t7", "--lines", "5"]);
    }

    #[test]
    fn other_commands_and_a_call_without_a_terminal_pass_through_unchanged() {
        assert_eq!(argv(&["ls", "--all"], Some("t7")), ["ls", "--all"]);
        assert_eq!(argv(&["exec", "--on", "box", "read"], Some("t7")), ["exec", "--on", "box", "read"]);
        assert_eq!(argv(&["read"], None), ["read"]);
    }
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Instant;

    /// A link whose connections answer like a core: one call at a time per
    /// connection, and a send with `wait` held until `release` gets a message.
    fn link_with_a_held_send() -> (Arc<CoreLink>, Arc<AtomicUsize>, mpsc::Sender<()>) {
        let (release, held) = mpsc::channel::<()>();
        let held = Arc::new(Mutex::new(held));
        let connections = Arc::new(AtomicUsize::new(0));
        let counted = connections.clone();
        let link = CoreLink::connecting(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            let held = held.clone();
            Ok(Core::scripted(move |method, params| {
                if method == "terminal.send" && params["wait"] == true {
                    let _ = held.lock().unwrap().recv();
                }
                Ok(match method {
                    "terminal.list" => json!({"terminals": []}),
                    "terminal.send" => json!({"started": true, "status": "done", "turn": 1}),
                    _ => Value::Null,
                })
            }))
        });
        (Arc::new(link), connections, release)
    }

    #[test]
    fn a_send_the_core_holds_blocks_neither_other_calls_nor_other_sends() {
        let (link, connections, release) = link_with_a_held_send();
        link.list(&Labels::new(), false).unwrap();
        let waiting = {
            let link = link.clone();
            std::thread::spawn(move || link.send("t1", "long task", &SendOptions { wait: true, ..Default::default() }))
        };
        while connections.load(Ordering::SeqCst) < 2 {
            std::thread::yield_now();
        }
        let start = Instant::now();
        link.list(&Labels::new(), false).unwrap();
        assert_eq!(link.send("t2", "hello", &SendOptions::default()).unwrap().turn, 1);
        assert!(start.elapsed() < Duration::from_secs(2), "calls waited behind the held send: {:?}", start.elapsed());
        assert_eq!(connections.load(Ordering::SeqCst), 3, "one shared connection plus one per send");
        release.send(()).unwrap();
        waiting.join().unwrap().unwrap();
    }

    #[test]
    fn a_cached_connection_the_core_closed_connects_again_before_the_call() {
        let (link, connections, _release) = link_with_a_held_send();
        *crate::lock(&link.core) = Some(Core::offline());
        link.list(&Labels::new(), false).unwrap();
        assert_eq!(connections.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_send_with_no_reply_says_the_text_may_still_arrive_and_how_to_look() {
        let no_reply = anyhow::Error::new(core_client::NoReply { method: "terminal.send".into(), after: Duration::from_secs(60) });
        let error = send_error("t9t", &no_reply);
        assert_eq!(error.data.kind, ErrorKind::Unavailable);
        assert!(error.message.contains("no reply from core"), "{}", error.message);
        assert!(error.data.hint.contains("may still arrive") && error.data.hint.contains("hc read t9t"), "{}", error.data.hint);
        let refused = send_error("t9t", &anyhow::anyhow!("lost the core"));
        assert!(refused.data.hint.is_empty());
    }
}
