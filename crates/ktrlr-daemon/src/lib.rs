//! The ktrl daemon: the one process that opens the task database. Clients
//! talk JSON-RPC over a Unix socket (`ktrlr-proto`); every op is declared in
//! `ktrlr-ops` and bound to a handler here.

mod actions;
mod agent_address;
mod agent_alerts;
mod agent_drivers;
mod agent_exits;
mod agent_launches;
mod agent_rows;
mod agent_sessions;
mod agent_trust;
mod agent_wiring;
mod agent_workspaces;
mod agent_wrappers;
mod agents;
mod apps;
mod asks;
mod bounded;
mod built_in;
mod chats;
mod cloud;
mod cloud_client;
mod cloud_news;
mod cloud_uploads;
pub mod config;
mod config_file;
mod contain;
mod conversation;
mod daemon_paths;
mod daemon_update;
mod debug_profile;
mod debug_stats;
mod default_migrate;
mod diff;
mod drive;
mod drive_comments;
mod drive_glossary;
mod drive_table;
mod drive_tags;
mod errors;
mod events;
mod file_watch;
mod forge;
mod forwards;
mod github;
mod hang_watch;
mod herdr_labels;
mod inbox;
mod inbox_image;
mod inbox_migrate;
mod item_tags;
mod jobs;
mod kv;
mod late_answers;
mod listening;
mod logging;
mod machines;
mod mcp_header;
mod memories;
mod meter;
mod notifications;
mod op_ids;
mod paths;
mod pieces;
mod pins;
mod platform;
mod plugin_bindings;
mod plugin_db;
mod plugin_index;
mod plugin_installs;
mod plugin_migrate;
mod plugin_mods;
mod plugin_move;
mod plugin_pieces;
mod plugin_trust;
mod plugin_updates;
mod plugins;
mod port_listening;
mod powershell;
mod private_data;
mod proc_stats;
mod push;
mod repeats;
mod repo_changes;
mod repo_checkout;
mod repo_folders;
mod repo_info;
mod review_publish;
mod review_standing;
mod reviews;
mod router;
pub mod rules;
mod rules_copy;
mod rules_handlers;
mod run_service;
mod running_ops;
mod scheduler;
mod ship;
mod surface;
mod unattended;
mod user;
mod workflow_starts;
// Only the lock tests build the schemas: the built-in plugin ships the checked-in copies in api/schemas/.
#[cfg(test)]
mod schemas;
mod server;
mod session_runs;
mod session_setup;
mod session_token;
mod setup_check;
mod share;
mod skills;
mod tasks;
pub mod terminals;
mod text;
mod watch_roots;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use ktrlr_kernel::Timestamp;
use ktrlr_proto::{Paths, Topic};
use ktrlr_tasks::TaskStore;
use runs::RunStore;
use sessions::SessionStore;

pub use agent_sessions::session_handlers;
pub use agent_workspaces::workspace_handlers;
pub use config::Config;
pub use conversation::AgentPatience;
pub use drive::drive_handlers;
pub use events::{EventHub, Subscription};
pub use late_answers::LateAnswerPatience;
pub use logging::{LogHandle, init_logging};
pub use machines::{CoreInstaller, GithubReleases, HcMachines, HcOutput, Installer, MachineCatalog, ReleaseSource, machine_handlers};
pub use mcp_header::mcp_header;
pub use notifications::notification_handlers;
pub use pins::pin_handlers;
pub use router::{Caller, Ctx, Router};
pub use rules_handlers::rules_handlers;
pub use run_service::run_handlers;
pub use scheduler::{Clock, schedule_handlers};
pub use share::ShareClock;
pub use tasks::task_handlers;
pub use terminals::{ChangeStream, CoreLink, Terminals, terminal_handlers};

/// Binds every op in the catalog.
pub fn all_handlers(router: &mut Router) {
    task_handlers(router);
    terminal_handlers(router);
    kv::kv_handlers(router);
    session_handlers(router);
    conversation::conversation_handlers(router);
    asks::ask_handlers(router);
    diff::diff_handlers(router);
    ship::ship_handlers(router);
    reviews::review_handlers(router);
    memories::memory_handlers(router);
    user::user_handlers(router);
    share::share_handlers(router);
    daemon_paths::daemon_paths_handlers(router);
    daemon_update::daemon_update_handlers(router);
    debug_stats::handlers(router);
    debug_profile::handlers(router);
    inbox::inbox_handlers(router);
    actions::action_handlers(router);
    run_handlers(router);
    machine_handlers(router);
    forwards::port_handlers(router);
    port_listening::handlers(router);
    pin_handlers(router);
    notification_handlers(router);
    push::push_handlers(router);
    item_tags::tag_handlers(router);
    workspace_handlers(router);
    pieces::piece_handlers(router);
    plugins::plugin_handlers(router);
    plugin_index::plugin_index_handlers(router);
    jobs::job_handlers(router);
    plugin_move::handlers(router);
    plugin_installs::handlers(router);
    plugin_updates::handlers(router);
    plugin_bindings::handlers(router);
    plugin_mods::handlers(router);
    default_migrate::handlers(router);
    cloud::handlers(router);
    rules_handlers(router);
    schedule_handlers(router);
    drive_handlers(router);
    drive_glossary::handlers(router);
    drive_comments::drive_comment_handlers(router);
    drive_table::drive_table_handlers(router);
    file_watch::handlers(router);
    agents::agent_handlers(router);
    agent_drivers::handlers(router);
    repo_folders::repo_folder_handlers(router);
    repo_checkout::repo_checkout_handlers(router);
    setup_check::setup_handlers(router);
}

/// Moves a folder to the Trash of this machine.
pub type TrashFn = Arc<dyn Fn(&Path) -> std::io::Result<()> + Send + Sync>;

pub type ConfigHook = Arc<dyn Fn(&Config) + Send + Sync>;

/// See [`DaemonOptions::push_clock`].
pub type PushClock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// See [`DaemonOptions::before_job`].
pub type JobHook = Arc<dyn Fn(&str) + Send + Sync>;

/// See [`DaemonOptions::before_role_write`].
pub type RoleWriteHook = Arc<dyn Fn() + Send + Sync>;

/// See [`DaemonOptions::replay_hook`].
pub type ReplayHook = Arc<dyn Fn(&serde_json::Value) + Send + Sync>;

/// See [`DaemonOptions::agent_start_hook`].
pub type AgentStartHook = Arc<dyn Fn(AgentStartStep) + Send + Sync>;

/// Where the start of an agent's process, or its switch to the terminal, stands when [`DaemonOptions::agent_start_hook`] runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentStartStep {
    /// A daemon start is about to end a hosted process of a switch that a restart cut off.
    EndingCutSwitch,
    /// A caller found no process, or wants to change or end the agent, before it waits for another caller's start of the same agent.
    Wanted,
    /// The one caller that starts the process, before it launches anything.
    Launching,
    /// A new mode, model or effort ended the process it needed to end, before it is in the agent's row.
    Changing,
    /// The agent goes to its terminal, or gets a new one: a process it had ended and its row says so, before the terminal starts.
    OpeningTerminal,
    /// The new agent of a `session.switch` runs, before the old one's row closes.
    Replacing,
}

pub struct DaemonOptions {
    pub paths: Paths,
    /// Lines a subscriber may have queued before it counts as behind.
    pub queue_len: usize,
    pub heartbeat: Duration,
    pub write_timeout: Duration,
    /// Called with the config at open and after every reload of `daemon.json`.
    /// `run` uses it to retarget the log filter; tests leave it unset because
    /// they must not touch the global subscriber.
    pub on_config: Option<ConfigHook>,
    /// The core the terminal and session ops use. Unset: the pinned core,
    /// connected on first use. Tests put a fake here.
    pub terminals: Option<Arc<dyn Terminals>>,
    /// The real core's link, shared with `machines`, so that both wait for the same start. Not in `terminals`: a core there is
    /// injected, and `agent_launches::run_checked` does not check the sign-in of an agent on one.
    pub core: Option<Arc<CoreLink>>,
    /// Where the machine list comes from: core's `hc machine`. Unset: no machines, so a daemon that tests open on their own never reads the real list.
    pub machines: Option<Arc<dyn MachineCatalog>>,
    /// Puts ktrl on a machine for `machine.add`. Unset: copy over ssh.
    pub installer: Option<Arc<dyn Installer>>,
    /// Where `daemon.update` reads channel manifests and builds. Tests put a folder here.
    pub releases: Arc<dyn ReleaseSource>,
    /// The folder of the `ktrl` link on this machine's PATH, which `daemon.update` repoints. Default: `~/.local/bin`. Tests put a temp folder here, so none touches the real home.
    pub local_bin: PathBuf,
    /// Where claude keeps its conversations, for the check that decides whether a restarted chat can resume. Unset: `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
    pub claude_config_dir: Option<PathBuf>,
    /// Where codex keeps its threads, for the conversation view. Unset: `$CODEX_HOME`, else `~/.codex`.
    /// Set, the Editor brake reads this folder as codex's home instead of asking the shell that starts codex, so only tests set it.
    pub codex_home: Option<PathBuf>,
    /// The login shell the Editor brake asks where codex's home is (`conversation::start_host_probe`). Unset: the user's own (`$SHELL`). Set,
    /// the shell's answer counts even where `codex_home` is set. Tests put a fake shell here.
    pub codex_probe_shell: Option<PathBuf>,
    /// Where an administrator keeps codex's rules and requirements, which the Editor brake reads. Default: `/etc/codex`. Tests put a temp folder here.
    pub codex_system_dir: PathBuf,
    /// The last folder above a codex conversation's folder whose `.codex` the Editor brake reads. Default: none, so every parent counts.
    /// Tests set a temp folder, so a `.codex` elsewhere on the machine does not change a verdict.
    pub codex_project_ceiling: Option<PathBuf>,
    /// Where pi keeps its sessions, for the conversation view. Unset: `$PI_CODING_AGENT_SESSION_DIR`, else `sessions` in
    /// `$PI_CODING_AGENT_DIR` or `~/.pi/agent`. Set, pi's `settings.json` is read from its parent folder.
    pub pi_sessions_dir: Option<PathBuf>,
    /// How `workspace.delete` removes a folder. Production: the OS Trash. Tests record the path or move it into a temp folder, so a test never fills the real Trash.
    pub trash: TrashFn,
    /// The time schedules are read by. Production: now, in the machine's time zone. Tests fix it and call `Daemon::tick_schedules` with the time they want.
    pub clock: Clock,
    /// Whether the built-in `ktrlr` plugin's workspace and skill packages load. Tests that count a machine's workspaces turn it off.
    pub built_in_plugin: bool,
    /// The `gh` program that reads pull requests. Tests put a fake here.
    pub gh_program: PathBuf,
    /// The `curl` program that calls the Gitea API. Tests put a fake here.
    pub curl_program: PathBuf,
    /// tea's config, where the Gitea token lives. Tests put a fixture here.
    pub tea_config: PathBuf,
    /// How often the daemon reads each session's pull request. GitHub rate limits calls and a view of one machine needs no faster answer, so production reads every minute; tests shorten it.
    pub pr_poll: Duration,
    /// How often the daemon reads the git status of a session that an agent works in or an app shows. Tests shorten it.
    pub git_status_poll: Duration,
    /// How far a hosted conversation agent's log grows past where a reattach starts its replay before an idle send moves
    /// that start up to the send (claude and pi, `conversation::host`). The replay after a restart then reads only the
    /// log since. Tests shorten it.
    pub conversation_compact_after: u64,
    /// How often the daemon reads the status file of a background subagent that pi does not report. Tests shorten it.
    pub background_run_poll: Duration,
    /// How long the daemon waits for a conversation agent that does not read its input or does not stop. Tests shorten it.
    pub agent_patience: AgentPatience,
    /// How long the late answer to an ask waits for what the daemon cannot see. Tests shorten it.
    pub late_answer_patience: LateAnswerPatience,
    /// Whether the daemon turns old `inbox/*.yaml` sheets into workflows at start. `KTRLR_WORKFLOW_MIGRATE=manual` turns it off, so
    /// `workflow.migrate` (with `--dry-run`) can print the plan first.
    pub migrate_workflows: bool,
    /// Called at the start of each inbox poll job with its source (`<workflow>/<node>`) and each schedule the scheduler deals with
    /// (`<workspace>/<schedule>`), on the thread that runs it. Production: unset. Tests panic in it, to check that one job that fails
    /// leaves the others running and shows as its problem.
    pub before_job: Option<JobHook>,
    /// Called by `drive.move` after the item moved on disk and before anything is told of it. Production: unset. Tests wait in it, to
    /// check that the watcher does not report the half-done move.
    pub during_drive_move: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Called on the conversation thread after each record a hosted agent's log brings is applied, and before the next one:
    /// the records of a replay (the log from before this daemon started) and the live ones. Production: unset. Tests block
    /// in it to look at the conversation between two records, or to force the order of a send and a line.
    pub replay_hook: Option<ReplayHook>,
    /// Called on the share worker after an Editor's message passed the brake and the state lock is dropped, right before the message is
    /// written to the agent. Production: unset. Tests switch the agent's mode in it, to prove the write checks the brake again.
    pub before_role_write: Option<RoleWriteHook>,
    /// Called on the share worker after an Editor's proposal was found waiting and before the worker decides it, with no lock held.
    /// Production: unset. Tests let the host approve in this gap, to prove the worker backs off and the agent gets the message once.
    pub before_role_decide: Option<RoleWriteHook>,
    /// Called on the share worker after an Editor's answer arrived and before the worker decides it, with no lock held. Production: unset.
    /// Tests lower the guest, change the level or answer as the host in this gap, to prove the answer then does nothing.
    pub before_answer_decide: Option<RoleWriteHook>,
    /// Called where an agent's process or its terminal is started (`AgentStartStep`), on the caller's thread with no lock held.
    /// Production: unset. Tests hold a start in it, to prove a second caller waits for that start instead of starting another.
    pub agent_start_hook: Option<AgentStartHook>,
    /// Whether the daemon's watchers (config files, `file.watch`, Drive, inbox workflows, plugins, agent workspaces) also take the
    /// OS's file events (FSEvents, inotify). They see every change through their once-a-second look anyway; the events only make
    /// it sooner. Tests turn them off to prove the look alone sees a change, because a loaded macOS can deliver FSEvents minutes late.
    pub file_events: bool,
    /// The clock the share timers read (the code's ten minutes, a share's `ends_at`), in milliseconds since the Unix epoch.
    /// Production: the system clock. Tests move their own and call `Daemon::tick_shares`.
    pub share_clock: Option<ShareClock>,
    /// The clock the push sender reads for its wait after desktop input and its retries, in milliseconds since the Unix epoch.
    /// Production: the system clock. Tests move their own and call `Daemon::tick_push`.
    pub push_clock: Option<PushClock>,
    /// Binds the share endpoint on 127.0.0.1 only and uses no relay, whatever `share.relay` says, so a test reaches nothing past
    /// this machine. Production: false.
    pub share_loopback: bool,
    /// Trusts the self-signed certificate of the relay a test runs on this machine (`share::run_test_relay`). Production: absent.
    #[cfg(feature = "test-utils")]
    pub share_insecure_relay_tls: bool,
}

impl DaemonOptions {
    pub fn new(paths: Paths) -> Self {
        DaemonOptions {
            paths,
            queue_len: 1024,
            heartbeat: Duration::from_secs(15),
            write_timeout: Duration::from_secs(30),
            on_config: None,
            terminals: None,
            core: None,
            machines: None,
            installer: None,
            releases: Arc::new(GithubReleases),
            local_bin: std::env::home_dir().unwrap_or_default().join(".local/bin"),
            claude_config_dir: None,
            codex_home: None,
            codex_probe_shell: None,
            codex_system_dir: PathBuf::from(conversation::codex_host::SYSTEM_DIR),
            codex_project_ceiling: None,
            pi_sessions_dir: None,
            trash: Arc::new(|path| trash::delete(path).map_err(std::io::Error::other)),
            clock: scheduler::system_clock(),
            built_in_plugin: true,
            gh_program: PathBuf::from("gh"),
            curl_program: PathBuf::from("curl"),
            tea_config: std::env::home_dir().unwrap_or_default().join(".config/tea/config.yml"),
            pr_poll: Duration::from_secs(60),
            git_status_poll: Duration::from_secs(5),
            conversation_compact_after: 8 * 1024 * 1024,
            background_run_poll: Duration::from_secs(3),
            agent_patience: AgentPatience::default(),
            late_answer_patience: LateAnswerPatience::default(),
            migrate_workflows: std::env::var("KTRLR_WORKFLOW_MIGRATE").map_or(true, |mode| mode != "manual"),
            before_job: None,
            during_drive_move: None,
            replay_hook: None,
            before_role_write: None,
            before_role_decide: None,
            before_answer_decide: None,
            agent_start_hook: None,
            file_events: true,
            share_clock: None,
            push_clock: None,
            // scripts/share-fixture runs two scratch apps that share through a code server on this machine. Loopback only narrows where
            // a share can reach, so the variable never widens anything.
            share_loopback: std::env::var_os("KTRLR_SHARE_LOOPBACK").is_some_and(|value| value == "1"),
            #[cfg(feature = "test-utils")]
            share_insecure_relay_tls: false,
        }
    }
}

pub struct State {
    pub tasks: TaskStore,
    pub hub: EventHub,
    pub sessions: SessionStore,
    pub runs: RunStore,
    /// The reviews of this machine's sessions. In memory until the daemon opens `reviews.db`.
    pub(crate) reviews: ::reviews::Store,
    /// Where each shown branch description's commit stands, filled off the lock (`review_standing`).
    pub(crate) standings: review_standing::Standings,
    pub(crate) memories: ::memories::MemoryStore,
    /// `Config::user`, kept here for handlers that hold the state lock and not the config: the config watcher updates it.
    pub(crate) user: String,
    pub(crate) live: agent_sessions::LiveSessions,
    /// When this daemon last typed into a terminal, by address (`terminals::note_typed`).
    pub(crate) typed_at: HashMap<String, Instant>,
    /// When this daemon started: an agent closed before it is one an earlier daemon closed (`agent_rows::adopt_live`).
    pub(crate) started: ktrlr_kernel::Timestamp,
    /// The terminals this daemon asked core for.
    pub(crate) starts: agent_launches::Starts,
    /// The conversation view's agent processes and items, by session.
    pub(crate) conversations: conversation::Conversations,
    /// The asks of this machine's sessions.
    pub(crate) asks: asks::Asks,
    /// The links to other machines, as the link threads report them.
    pub(crate) links: machines::LinkTable,
    /// Why the newest edit of `daemon.json` was refused; None when it applied.
    pub(crate) config_error: Option<String>,
    /// The local agent workspaces as read from disk. `agent_workspaces::snapshot` adds what changes without a read: chat counts, tags and
    /// schedule switches.
    pub(crate) workspace_rows: Vec<serde_json::Value>,
    /// Wakes the herdr label sync when the pin list changes.
    pub(crate) pins_changed: Arc<herdr_labels::Wake>,
    /// This machine's key/value records. In memory until the daemon opens `kv.db`.
    pub(crate) kv: kv::KvStore,
    /// The inboxes, the workflows with their sources, and the items. In memory until the daemon opens `inbox.db`.
    pub(crate) inbox: inbox::InboxState,
    /// The running apps' own reports. Not kept across restarts: they are only about where the person sits now and what they see.
    pub(crate) apps: apps::Apps,
    /// The conversations this machine shares with guests. In memory only: a restart ends them.
    pub(crate) shares: share::Shares,
    /// The push notifications that wait to be sent. In memory on purpose (`push`).
    pub(crate) push: push::Outbox,
    /// The conversation agents of linked machines, as their session events last had them, for their alerts.
    pub(crate) linked_agents: agent_alerts::Linked,
}

impl State {
    pub fn new(tasks: TaskStore, sessions: SessionStore, runs: RunStore) -> Self {
        State {
            tasks,
            hub: EventHub::default(),
            sessions,
            runs,
            reviews: ::reviews::Store::open_in_memory().expect("an in-memory database opens"),
            standings: Default::default(),
            memories: ::memories::MemoryStore::open_in_memory().expect("an in-memory database opens"),
            user: config::login_name(),
            live: Default::default(),
            typed_at: HashMap::new(),
            started: ktrlr_kernel::Timestamp::now(),
            starts: Default::default(),
            conversations: Default::default(),
            asks: Default::default(),
            links: Default::default(),
            config_error: None,
            workspace_rows: Vec::new(),
            pins_changed: Default::default(),
            kv: kv::KvStore::open_in_memory().expect("an in-memory database opens"),
            inbox: inbox::InboxState::in_memory(),
            apps: Default::default(),
            shares: Default::default(),
            push: Default::default(),
            linked_agents: Default::default(),
        }
    }
}

#[derive(Clone)]
pub struct Daemon {
    inner: Arc<Inner>,
}

/// A unit test's daemon, stopped when it drops. A daemon that was never stopped keeps its threads, and they write into its home after
/// the test removed it: the plugin reload made `config/plugins/personal` again, and runs left dozens of such folders in TMPDIR.
#[cfg(test)]
pub(crate) struct TestDaemon(pub(crate) Daemon);

#[cfg(test)]
impl std::ops::Deref for TestDaemon {
    type Target = Daemon;

    fn deref(&self) -> &Daemon {
        &self.0
    }
}

#[cfg(test)]
impl Drop for TestDaemon {
    fn drop(&mut self) {
        self.0.stop();
    }
}

struct Inner {
    state: Mutex<State>,
    router: Router,
    options: DaemonOptions,
    /// The last good `daemon.json`, replaced by the watcher.
    config: Arc<Mutex<Config>>,
    terminals: Arc<dyn Terminals>,
    machines: machines::Hub,
    /// Ports of other machines forwarded here (`port.*`).
    forwards: forwards::Forwards,
    /// The process groups of running conversation agents, which the daemon's stop ends.
    conversation_groups: conversation::group::Groups,
    /// The conversation agents whose process a caller is starting now (`conversation::starts`).
    conversation_starts: conversation::starts::Starts,
    /// The sessions that a `session.delete` ends now (`conversation::cut_switch::Deleting`).
    deleting_sessions: Mutex<std::collections::BTreeSet<String>>,
    /// What each ACP agent's `initialize` said it can do, by program and command line (`conversation::acp_list`).
    acp_capabilities: conversation::acp_list::CapabilityCache,
    agent_drivers: agent_drivers::Runtime,
    op_ids: op_ids::OpIds,
    workspaces: agent_workspaces::Workspaces,
    plugins: plugins::Runtime,
    drive_watch: drive::DriveWatch,
    /// The same as `State::push`'s, for a stop that must not wait for the state.
    push_signal: Arc<push::Signal>,
    /// `State::asks`' wake, for a stop that must not wait for the state lock.
    asks_wake: Arc<asks::Wake>,
    file_watch: file_watch::FileWatch,
    drive_index: drive::Indexer,
    /// Open CSV and TSV tables for `drive.table`.
    drive_tables: drive_table::Tables,
    /// What this hub pushed to Ktrlr Cloud (`cloud.db`).
    cloud_uploads: cloud_uploads::Uploads,
    scheduler: scheduler::Scheduler,
    runs: run_service::Runs,
    /// Where the daemon clones session checkouts.
    repos_dir: PathBuf,
    /// The session watcher runs.
    watching: AtomicBool,
    checkout_turns: agent_sessions::CheckoutTurns,
    /// Makes installs, updates and removals run one after the other, so two never fetch into or swap the same folder.
    installing: Mutex<()>,
    /// Makes plugin update checks run one after the other, so the last to finish is the newest.
    checking_updates: Mutex<()>,
    /// Two posts of a review must not interleave: the second would read the comments as not posted yet and send them again.
    posting_review: Mutex<()>,
    herdr_labels: herdr_labels::HerdrLabels,
    inbox: inbox::Runtime,
    actions: actions::Runtime,
    github: github::Github,
    started_at: Timestamp,
    stopping: AtomicBool,
    /// `stop` notifies it, so a loop that naps holds no `Arc<Inner>` past the stop.
    stop_wake: (Mutex<()>, Condvar),
    /// Ends the git poll's nap: a session came on screen.
    git_check_due: AtomicBool,
    /// Where `serve` listens, so `stop` can wake `accept` by connecting.
    socket: Mutex<Option<PathBuf>>,
    connections: Mutex<server::Connections>,
    /// The ops that run now, for the log (`hang_watch`).
    pub(crate) running_ops: running_ops::RunningOps,
    debug_stats: debug_stats::Stats,
    /// Dropping it stops the watch and, with it, the reload thread.
    /// Set once the daemon exists, so every change the watch reports (also one made while the watch starts) runs the full change path.
    config_watcher: Mutex<Option<config::Watch>>,
}

impl Inner {
    /// A panic in a handler must not take the daemon down with a poisoned lock.
    #[track_caller]
    fn state(&self) -> meter::StateGuard<'_> {
        let at = std::panic::Location::caller();
        self.state_for(|| format!("{}:{}", at.file().rsplit('/').next().unwrap_or_default(), at.line()))
    }

    /// The state lock, with the holder's name for the bench.
    fn state_for(&self, holder: impl Fn() -> String) -> meter::StateGuard<'_> {
        // Only a call that has to wait is marked as waiting, so a stop can tell it from one at work.
        let state = match self.state.try_lock() {
            Ok(state) => state,
            // This error holds the lock: a second try would wait for it forever.
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let _waited = spawn::meter::span("lock_wait", &holder);
                server::waiting(|| lock(&self.state))
            }
        };
        meter::StateGuard::new(state, spawn::meter::span("lock_held", &holder))
    }

    /// Waits `wait`, or less when the daemon stops.
    ///
    /// A thread that holds an `Arc<Inner>` keeps every file watch of the daemon alive, so a loop must not sleep through a stop.
    fn nap(&self, wait: Duration) {
        let (mutex, wake) = &self.stop_wake;
        let guard = lock(mutex);
        drop(wake.wait_timeout_while(guard, wait, |_| !self.stopping.load(Ordering::SeqCst)));
    }

    /// The git poll's nap: also ends when `check_git_soon` asks for a pass.
    fn nap_until_git_check(&self, wait: Duration) {
        let (mutex, wake) = &self.stop_wake;
        let guard = lock(mutex);
        drop(wake.wait_timeout_while(guard, wait, |_| !self.stopping.load(Ordering::SeqCst) && !self.git_check_due.swap(false, Ordering::SeqCst)));
    }

    fn push_now(&self) -> i64 {
        self.options.push_clock.as_ref().map_or_else(now_ms, |clock| clock())
    }

    /// Starts the git poll's next pass now. It reads only the checkouts that are due.
    fn check_git_soon(&self) {
        self.git_check_due.store(true, Ordering::SeqCst);
        self.wake_nappers();
    }

    fn wake_nappers(&self) {
        let (mutex, wake) = &self.stop_wake;
        let _guard = lock(mutex);
        wake.notify_all();
    }
}

/// Whether the daemon is open and not stopping, for a thread that holds it only weakly.
fn is_running(reach: &std::sync::Weak<Inner>) -> bool {
    reach.upgrade().is_some_and(|inner| !inner.stopping.load(Ordering::SeqCst))
}

/// Milliseconds since the Unix epoch, the unit the stores keep their times in.
pub(crate) fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Daemon {
    pub fn open(options: DaemonOptions) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&options.paths.data_home)?;
        let tasks = TaskStore::open(&options.paths.database())?;
        let sessions_db = options.paths.data_home.join("sessions.db");
        let knows_sessions = std::fs::metadata(&sessions_db).is_ok_and(|file| file.len() > 0);
        let mut sessions = SessionStore::open(&sessions_db)?;
        let mut runs = RunStore::open(&options.paths.data_home.join("runs.db"))?;
        run_service::fail_leftovers(&mut runs);
        agent_sessions::fail_leftovers(&mut sessions);
        conversation::queue::clean_at_open(&mut sessions);
        jobs::lift_legacy_switches(&options.paths.config_home, &options.paths.data_home);
        match config::move_agent_views(&options.paths.config_home) {
            Ok(true) => tracing::info!("moved agents.views to agents.open_in in daemon.json"),
            Ok(false) => {}
            Err(e) => tracing::warn!("cannot move agents.views to agents.open_in in daemon.json: {e}"),
        }
        let (initial, initial_error) = config::load_with_error(&options.paths.config_home, &Config::default());
        let initial = plugins::pin_default_collection(&options.paths.config_home, initial);
        if let Some(on_config) = &options.on_config {
            on_config(&initial);
        }
        let live_config = Arc::new(Mutex::new(initial.clone()));
        let mut router = Router::default();
        all_handlers(&mut router);
        let terminals = options.terminals.clone().unwrap_or_else(|| options.core.clone().unwrap_or_else(|| Arc::new(CoreLink::pinned())));
        let hub = machines::Hub::open(&options.paths.data_home, options.machines.clone(), options.installer.clone())?;
        let mut state = State::new(tasks, sessions, runs);
        state.kv = kv::KvStore::open(&options.paths.data_home.join("kv.db"))?;
        state.reviews = ::reviews::Store::open(&options.paths.data_home.join("reviews.db"))?;
        state.memories = ::memories::MemoryStore::open(&options.paths.data_home.join("memories.db"))?;
        state.inbox = inbox::InboxState::new(::inbox::InboxStore::open(&options.paths.data_home.join("inbox.db"))?);
        state.config_error = initial_error.clone();
        state.user = initial.user();
        state.starts = agent_launches::Starts::of_home(&hub.machine_id, &options.paths.data_home, knows_sessions);
        state.shares = share::Shares::new(options.share_clock.clone());
        let inner = Inner {
            push_signal: Arc::clone(&state.push.signal),
            asks_wake: Arc::clone(&state.asks.wake),
            state: Mutex::new(state),
            router,
            config: live_config,
            terminals,
            machines: hub,
            op_ids: op_ids::OpIds::open(&options.paths.data_home.join("op_ids.db"))?,
            workspaces: agent_workspaces::Workspaces::new(&options.paths.config_home),
            plugins: plugins::Runtime::open(&options.paths.data_home)?,
            drive_watch: drive::DriveWatch::default(),
            file_watch: file_watch::FileWatch::default(),
            drive_index: drive::Indexer::open(&options.paths.data_home.join("drive-index.db"))?,
            drive_tables: drive_table::Tables::default(),
            cloud_uploads: cloud_uploads::Uploads::open(&options.paths.data_home.join("cloud.db"))?,
            scheduler: scheduler::Scheduler::new(),
            runs: run_service::Runs::new(),
            repos_dir: options.paths.data_home.join("repos"),
            watching: AtomicBool::new(false),
            checkout_turns: Default::default(),
            installing: Mutex::default(),
            checking_updates: Mutex::default(),
            posting_review: Mutex::default(),
            herdr_labels: Default::default(),
            inbox: Default::default(),
            actions: Default::default(),
            github: Default::default(),
            options,
            started_at: Timestamp::now(),
            stopping: AtomicBool::new(false),
            stop_wake: Default::default(),
            git_check_due: Default::default(),
            socket: Mutex::new(None),
            connections: Mutex::default(),
            running_ops: running_ops::RunningOps::default(),
            debug_stats: debug_stats::Stats::default(),
            config_watcher: Mutex::new(None),
            forwards: Default::default(),
            conversation_groups: Default::default(),
            conversation_starts: Default::default(),
            deleting_sessions: Default::default(),
            acp_capabilities: Default::default(),
            agent_drivers: Default::default(),
        };
        let inner = Arc::new(inner);
        let reach = Arc::downgrade(&inner);
        let watcher = config::watch(&inner.options.paths.config_home, inner.options.file_events, initial, initial_error, move |config, error| {
            let Some(inner) = reach.upgrade() else { return };
            if let Some(on_config) = &inner.options.on_config {
                on_config(&config);
            }
            let user = config.user();
            *lock(&inner.config) = config;
            let kind = if error.is_some() { "config.invalid" } else { "config.changed" };
            {
                let mut state = inner.state();
                state.user = user;
                state.config_error = error.clone();
                state.hub.publish(Topic::Config, kind, serde_json::json!({ "file": config::FILE, "error": error }));
            }
            machines::config_changed(&inner);
            plugins::config_changed(&inner);
            agent_workspaces::reload(&inner);
            drive::rewatch(&inner);
            ship::config_changed(&inner);
            share::config_changed(&inner);
            scheduler::wake(&inner);
            inner.push_signal.notify();
        })?;
        *lock(&inner.config_watcher) = Some(watcher);
        // Before anything raises a notification: a new one replaces a held one about the same thing. The asks end first, so that
        // no note about one comes back.
        asks::at_start(&mut inner.state());
        inbox::repair_at_start(&mut inner.state());
        asks::start(&inner);
        late_answers::start(&inner);
        push::restore(&inner);
        machines::start_manager(&inner);
        inner.forwards.open_ledger(&inner.options.paths.run_dir);
        forwards::watch_sessions(&inner);
        debug_stats::start(&inner);
        share::start(&inner);
        meter::start();
        hang_watch::start(&inner);
        review_standing::start(&inner);
        // Plugins first: the workspace loader reads the enabled plugins' folders.
        plugins::start(&inner);
        agent_drivers::start(&inner);
        plugin_updates::start(&inner);
        // Before the loader's first read, so moved workspaces list under their new keys with their chats from the start.
        plugin_migrate::run(&inner);
        agent_workspaces::start(&inner);
        drive::start_indexer(&inner);
        drive::rewatch(&inner);
        if inner.options.migrate_workflows {
            inbox_migrate::run_at_start(&inner);
        }
        jobs::migrate_once(&inner);
        // After the workspaces and the old job switches load and before the scheduler and the poller start, so they start on the new ids.
        default_migrate::arm(&inner);
        // Before anything can launch an agent: no share outlives a restart, so an agent a share left in its skip mode is owed its earlier one.
        share::skip::recover_at_start(&inner);
        scheduler::start(&inner);
        inbox::start(&inner);
        actions::start(&inner);
        // Sessions from before a restart keep their status current without waiting for a call, and the herdr labels
        // follow a phone's change with no session open.
        conversation::cut_switch::note_unfinished(&inner);
        agent_sessions::ensure_watching(&inner);
        // Before the listener takes calls: a view that loaded first would start a second process.
        conversation::host::reattach_all(&inner);
        conversation::resume_all_at_start(&inner);
        share::skip::after_reattach(&inner);
        pins::start_migration(&inner);
        agent_alerts::start(&inner);
        cloud_news::start(&inner);
        push::start(&inner);
        memories::start_use_retention(&inner);
        private_data::lock_down(&inner.options.paths.data_home)?;
        Ok(Daemon { inner })
    }

    /// A daemon on a scratch home for unit tests of functions that take `Inner`: no core, no real agent folders, no listener.
    #[cfg(test)]
    pub(crate) fn open_for_test(root: &Path) -> TestDaemon {
        let paths = Paths::under(root);
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        std::fs::create_dir_all(&paths.data_home).unwrap();
        let mut options = DaemonOptions::new(paths.clone());
        options.built_in_plugin = false;
        options.migrate_workflows = false;
        options.terminals = Some(Arc::new(terminals::CoreLink::unreachable()));
        options.claude_config_dir = Some(paths.data_home.join("claude"));
        options.codex_home = Some(paths.data_home.join("codex"));
        options.pi_sessions_dir = Some(paths.data_home.join("pi/sessions"));
        options.gh_program = paths.data_home.join("fake-gh");
        options.curl_program = paths.data_home.join("fake-curl");
        options.tea_config = paths.data_home.join("tea.yml");
        options.local_bin = paths.data_home.join("local-bin");
        TestDaemon(Daemon::open(options).unwrap())
    }

    /// Deals with every schedule that came due by `now`, as the scheduler thread does each minute. Returns how many chats it started.
    /// Tests call it with a time of their own instead of waiting on the thread.
    pub fn tick_schedules(&self, now: &jiff::ZonedDateTime) -> usize {
        scheduler::tick(&self.inner, now)
    }

    /// Runs the share timers as of the share clock, as the share thread does each second: a share past its end, and a code nobody used in
    /// ten minutes, end as expired. Tests move `DaemonOptions::share_clock` and call it instead of waiting.
    pub fn tick_shares(&self) {
        share::tick(&self.inner);
    }

    /// Looks at the push queue again. Tests move `DaemonOptions::push_clock` and call it instead of waiting.
    pub fn tick_push(&self) {
        self.inner.push_signal.notify();
    }

    /// Whether the push sender has nothing left to do before the clock moves or a new wake.
    pub fn push_settled(&self) -> bool {
        self.inner.push_signal.settled()
    }

    /// How many times the share thread woke. Idle, it wakes once a second for its timers; tests hold it to that.
    pub fn share_loop_passes(&self) -> usize {
        self.inner.state().shares.passes()
    }

    /// How many share endpoints were closed to the end. A share's last end closes its endpoint on a thread of its own, so a test waits for this to rise.
    pub fn share_endpoints_closed(&self) -> usize {
        self.inner.state().shares.endpoints_closed()
    }

    /// Whether the share runtime and endpoint exist. They do only while a hosted share is pending or live.
    pub fn share_engine_open(&self) -> bool {
        self.inner.state().shares.engine_open()
    }

    /// Closes the live link of one guest of a hosted share from the host side, with no goodbye, as a lost network does. The host sees the
    /// guest as lost and not broken, so the guest can dial in again. Returns whether the guest had a link. `share` is the share's bare id.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn drop_share_guest_link(&self, share: &str, guest: u8) -> bool {
        self.inner.state().shares.drop_guest_link(share, guest)
    }

    /// Runs the memory use retention as of `now`, as its thread does each day. Returns how many rows it removed.
    pub fn prune_memory_uses(&self, now: &jiff::ZonedDateTime) -> usize {
        memories::prune_uses(&self.inner, now)
    }
}

/// `ktrl daemon run`: take `daemon.lock`, refuse when a daemon answers, unlink
/// a stale socket, bind and serve until `daemon.stop`. Call it before the process opens a file or starts a thread: on Unix it
/// closes every file above stderr first.
pub fn run(paths: Paths) -> anyhow::Result<()> {
    platform::run(paths)
}

pub use platform::{Listener, Stream};

/// Runs one op. A session op that names another machine goes there and a list merges every machine (`machines::route`); the rest run here.
pub(crate) fn call(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, mut params: serde_json::Value) -> Result<serde_json::Value, ktrlr_proto::RpcError> {
    machines::inputs::normalize(method, &mut params);
    match machines::route(inner, caller, method, params) {
        machines::Routed::Done(result) => result,
        machines::Routed::Here(mut params) => {
            surface::as_older(method, &mut params)?;
            let key = op_ids::take_key(&mut params)?;
            match key {
                Some(key) if op_ids::takes_key(method) => inner.op_ids.run(&key, method, &params.clone(), || call_here(inner, caller, method, params)),
                _ => call_here(inner, caller, method, params),
            }
        }
    }
}

/// Runs one op on this daemon's own data: a free handler takes the state lock itself, any other runs under it.
pub(crate) fn call_here(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, params: serde_json::Value) -> Result<serde_json::Value, ktrlr_proto::RpcError> {
    if inner.router.is_free(method) {
        let Some(limit) = bounded::limit(method) else { return inner.router.call_free(inner, caller, method, params) };
        let (inner, caller, op) = (Arc::clone(inner), caller.cloned(), method.to_owned());
        let reads = params.to_string();
        return bounded::run(method, &reads, limit, move || inner.router.call_free(&inner, caller.as_ref(), &op, params))?;
    }
    let mut state = inner.state_for(|| method.to_owned());
    let mut ctx = Ctx { caller, state: &mut state };
    inner.router.call(&mut ctx, method, params)
}

#[cfg(test)]
mod private_data_tests {
    use super::Daemon;

    #[cfg(unix)]
    #[test]
    fn a_new_daemons_data_home_and_databases_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let daemon = Daemon::open_for_test(dir.path());
        let data = &daemon.inner.options.paths.data_home;
        let mode = |name: &str| std::fs::metadata(data.join(name)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(""), 0o700);
        for name in ["ktrlr.db", "sessions.db", "inbox.db", "kv.db", "memories.db"] {
            assert_eq!(mode(name), 0o600, "{name}");
        }
        let wal: Vec<_> = std::fs::read_dir(data).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with("-wal")).collect();
        assert!(wal.iter().all(|e| e.metadata().unwrap().permissions().mode() & 0o077 == 0), "every -wal is private");
    }
}

#[cfg(test)]
mod state_lock_tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::Daemon;

    #[test]
    fn a_panic_under_the_state_lock_leaves_the_lock_usable() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = Daemon::open_for_test(dir.path());
        let inner = Arc::clone(&daemon.inner);
        let panicked = std::thread::spawn(move || {
            let _state = inner.state();
            panic!("under the lock");
        });
        assert!(panicked.join().is_err());
        let (inner, (took, taken)) = (Arc::clone(&daemon.inner), std::sync::mpsc::channel());
        std::thread::spawn(move || {
            drop(inner.state());
            took.send(()).ok();
        });
        if taken.recv_timeout(Duration::from_secs(10)).is_err() {
            // Its stop takes the lock too, and would hang the test run.
            std::mem::forget(daemon);
            panic!("the state lock stays closed after a panic");
        }
    }
}
