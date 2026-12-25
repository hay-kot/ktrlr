//! `<config home>/daemon.json`: the daemon's own settings, reloaded while it runs.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ktrlr_ops::agent::rules::{AgentsConfig, Rule};
use serde::Deserialize;
use tracing_subscriber::EnvFilter;

pub const FILE: &str = "daemon.json";
const ERROR_FILE: &str = "daemon.error";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// A `tracing` env-filter string.
    pub log: String,
    /// Folders whose direct children are repositories. `~` expands where they are used.
    pub workspaces: Vec<String>,
    /// Repositories to offer beside the discovered ones.
    pub repos: Vec<RepoEntry>,
    /// Per-machine settings, keyed by the machine's name in core's list.
    pub machines: BTreeMap<String, MachineEntry>,
    /// Deadlines and backoff of the links to other machines.
    pub link: LinkConfig,
    /// This machine's agent workspaces: where they live and what this machine does with them.
    pub agent_workspaces: AgentWorkspacesConfig,
    /// Per-repo setup rules for the sessions this machine creates, merged in file order.
    pub rules: Vec<Rule>,
    /// The agents a session can run: named profiles and the default.
    pub agents: AgentsConfig,
    /// This machine's Drive.
    pub drive: DriveConfig,
    /// What a session's agent gets of ktrl at start, per agent program (`claude`, `codex`, `pi`).
    pub agent_wiring: BTreeMap<String, AgentWiring>,
    /// How many recycled clones of one repository this machine keeps for reuse. A recycle deletes the oldest above it.
    pub max_idle_clones: usize,
    /// Which forge hosts a git host, for the pull request each session shows: `{"github.example.com": "github"}`. `github.com` is github without an entry; a host with no entry gets no lookup.
    pub forges: BTreeMap<String, String>,
    /// What this machine does with its own tasks.
    pub tasks: TasksConfig,
    /// The person this daemon works for, as writes record their author. None is the OS login name; set it when two
    /// people share a login name. A preference that tells people apart, not an account.
    pub user: Option<String>,
    /// The plugin collections this machine loads.
    pub plugins: PluginsConfig,
    /// The Ktrlr Cloud server this machine pushes Drive documents to.
    pub cloud: CloudConfig,
    /// How this machine's standalone ktrl updates itself.
    pub updates: UpdatesConfig,
    /// Opening and watching the pull requests of this machine's sessions, under the rules' `ship` and each session's override.
    /// Everything is off by default.
    pub ship: sessions::ship::ShipLayer,
    /// Session sharing. Off by default: `share.enabled` gates hosting only, joining needs no opt-in.
    pub share: ShareConfig,
    /// Push notifications to the phones that registered with this machine.
    pub push: PushConfig,
}

impl Config {
    /// The user this daemon works for now.
    pub fn user(&self) -> String {
        self.user.as_deref().map(str::trim).filter(|u| !u.is_empty()).map_or_else(login_name, str::to_owned)
    }
}

/// The OS login name of this process, or `user` when the environment names none.
pub fn login_name() -> String {
    ["USER", "USERNAME", "LOGNAME"].iter().find_map(|key| std::env::var(key).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())).unwrap_or_else(|| "user".to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TasksConfig {
    /// How long a finished epic, with everything under it finished, stays in the lists before the daemon archives it:
    /// `90s`, `30m`, `12h` or `7d`, or `never`.
    pub archive_after: String,
}

impl Default for TasksConfig {
    fn default() -> Self {
        TasksConfig { archive_after: "7d".into() }
    }
}

impl TasksConfig {
    /// None for `never`.
    pub fn archive_after(&self) -> Result<Option<Duration>, String> {
        if self.archive_after == "never" {
            return Ok(None);
        }
        ktrlr_ops::core::tasks::parse_age(&self.archive_after)
            .map(|secs| Some(Duration::from_secs(secs)))
            .map_err(|_| format!("tasks.archive_after {:?} is a number and a unit (90s, 30m, 12h, 7d) or never", self.archive_after))
    }
}

/// Hive's `max_recycled` default: enough to start a few sessions of a repo without a fresh clone.
pub const DEFAULT_MAX_IDLE_CLONES: usize = 5;

/// One agent program's wiring: the `ktrl` MCP server and the shipped `ktrl-*` skills, added to its command line when a
/// session starts it. Nothing is written into the person's own agent config.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AgentWiring {
    pub mcp: bool,
    pub skills: bool,
}

/// The ACP agents take the MCP server in `session/new`, so only in the conversation view: their CLIs add none from
/// flags.
const ACP_WIRABLE: [&str; 3] = ["gemini", "copilot", "opencode"];

/// What each agent program can be given per session, which its driver says with `mcp.session_args` and
/// `skills.session_args`: claude takes both through one plugin, codex only the MCP server (its skills come from files
/// in the checkout), pi only skills. pi has MCP built in (checked on pi 1.8.0), but it reads servers only from
/// `~/.pi/agent/mcp.json` or a trusted project's `.pi/mcp.json`, with no flag for one run, and ktrlr never writes
/// either.
pub fn wirable() -> Vec<(&'static str, AgentWiring)> {
    let drivers = ::workspaces::driver::built_ins()
        .iter()
        .filter(|d| !ACP_WIRABLE.contains(&d.name.as_str()))
        .map(|d| (d.name.as_str(), AgentWiring { mcp: !d.mcp.session_args.is_empty(), skills: !d.skills.session_args.is_empty() }));
    drivers.chain(ACP_WIRABLE.map(|name| (name, AgentWiring { mcp: true, skills: false }))).collect()
}

pub fn check_wiring(agent: &str, wiring: AgentWiring) -> Result<(), String> {
    let wirable = wirable();
    let Some((_, can)) = wirable.iter().find(|(name, _)| *name == agent) else {
        let names: Vec<&str> = wirable.iter().map(|(name, _)| *name).collect();
        return Err(format!("agent_wiring.{agent}: ktrlr can wire {}", names.join(", ")));
    };
    check_takes(&format!("agent_wiring.{agent}"), agent, wiring, *can)
}

/// Whether `agent` can take `wiring`, set at `key` of daemon.json, given what its driver `can` take.
pub fn check_takes(key: &str, agent: &str, wiring: AgentWiring, can: AgentWiring) -> Result<(), String> {
    if wiring.mcp && !can.mcp {
        return Err(format!("{key}.mcp: {agent} takes MCP servers only from its own config"));
    }
    if wiring.skills && !can.skills {
        return Err(format!("{key}.skills: {agent} takes skills only from files in the checkout"));
    }
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PluginsConfig {
    /// Folders that each hold a `ktrlr-plugins.yaml`, in order: the first is the person's own and holds the default plugin. `~` expands.
    /// Absent: the daemon makes a default collection and writes it here. `[]`: no collections. An entry that is empty, not absolute or
    /// listed twice is not refused here: it shows as a problem on its own row and the rest load, so one bad entry never rejects the file.
    pub collections: Option<Vec<String>>,
    /// Where `plugin.install` puts the copies it fetches, one folder per source collection. `~` expands. Default: `plugins` in the data
    /// home. A copy keeps the folder it was installed into, so a change here applies to the next install or update.
    pub installed: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CloudConfig {
    /// The server's address, `https://cloud.example.com`. Plain `http://` only for a loopback host, so a token never crosses a
    /// network in the clear. `cloud.login` writes it.
    pub url: Option<String>,
    /// The file that holds the API token. Default: `cloud-token` in the config home. `~` expands. Never the token itself: the
    /// config file is the person's to edit and share, the token file is the daemon's, mode 0600.
    pub token_file: Option<String>,
    /// How often, in minutes, the hub pulls the comment threads of the documents it pushed. Default 5; 0 pulls only when
    /// asked (`cloud.pull_comments`).
    pub pull_minutes: Option<u32>,
    /// The inbox that gets an item when a pull brings comments by other people: `in-3k9x0abq`, or `box/in-3k9x0abq` for a
    /// linked machine's. Absent: no item.
    pub inbox: Option<String>,
}

/// The pull interval when `cloud.pull_minutes` is absent.
pub const DEFAULT_CLOUD_PULL_MINUTES: u32 = 5;

impl CloudConfig {
    pub fn pull_minutes(&self) -> u32 {
        self.pull_minutes.unwrap_or(DEFAULT_CLOUD_PULL_MINUTES)
    }

    pub fn inbox(&self) -> Option<&str> {
        self.inbox.as_deref().map(str::trim).filter(|inbox| !inbox.is_empty())
    }

    /// The server's address without a trailing `/`, when one is set.
    pub fn base_url(&self) -> Option<String> {
        self.url.as_deref().map(|url| url.trim().trim_end_matches('/').to_owned()).filter(|url| !url.is_empty())
    }

    pub fn token_path(&self, config_home: &Path) -> std::path::PathBuf {
        match &self.token_file {
            Some(file) => crate::paths::expand_home(file),
            None => config_home.join("cloud-token"),
        }
    }
}

/// Refuses an address the daemon could not push to safely: not http(s), or plain http to a host that is not this computer.
pub fn check_cloud_url(url: &str) -> Result<(), String> {
    let url = url.trim();
    if !url.contains("://") {
        return Err(format!("{url:?} is not an http(s) address"));
    }
    let (scheme, name) = ktrlr_ops::agent::share::scheme_and_host(url)?;
    match scheme {
        "https" => Ok(()),
        "http" if ktrlr_ops::agent::share::is_loopback_host(name) => Ok(()),
        "http" => Err(format!("{url:?} is plain http: use https, so the token is not sent in the clear (http is for localhost only)")),
        _ => Err(format!("{url:?} is not an http(s) address")),
    }
}

/// Where push notifications go. With no registered phone nothing is sent, whatever this says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PushConfig {
    /// The relay's address: https, or http for a loopback host. Empty turns push off.
    pub relay: String,
}

pub const DEFAULT_PUSH_RELAY: &str = "https://cloud.ktrlr.app/push";

impl Default for PushConfig {
    fn default() -> Self {
        Self { relay: DEFAULT_PUSH_RELAY.to_owned() }
    }
}

/// Refuses a relay address that would send handles in the clear over a network.
fn check_push_relay(url: &str) -> Result<(), String> {
    let refused = || Err(format!("{url:?} is not an https address (http is for localhost only)"));
    if !url.contains("://") {
        return refused();
    }
    match ktrlr_ops::agent::share::scheme_and_host(url)? {
        ("https", _) => Ok(()),
        ("http", host) if ktrlr_ops::agent::share::is_loopback_host(host) => Ok(()),
        _ => refused(),
    }
}

/// Session sharing. The two addresses are provisional defaults until the servers are stood up: the relay's host, and
/// Ktrlr Cloud's host for the code server (its `/codes` route). A changed `relay` or `code_server` applies to the next
/// pairing; links that are already live keep theirs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ShareConfig {
    /// Whether this machine may host shared conversations. Default: false.
    pub enabled: bool,
    /// The relay's address: https, or http for a loopback host.
    pub relay: String,
    /// The code server's address, a Ktrlr Cloud server's `/codes`: wss, or ws for a loopback host. No Cloud account is
    /// needed and none is sent.
    pub code_server: String,
    /// The name this machine joins shares under when `share.join` is given none. Empty: none set.
    pub name: String,
    /// Whether the sharing endpoint opens no IP socket, so every byte goes through the relay and the address it gives a peer carries
    /// no IP address of this machine. Applies to the next endpoint bind: an endpoint that is open keeps its sockets until sharing
    /// goes idle. Default: false.
    pub relay_only: bool,
}

impl Default for ShareConfig {
    fn default() -> Self {
        Self { enabled: false, relay: ktrlr_ops::agent::share::DEFAULT_RELAY.to_owned(), code_server: ktrlr_ops::agent::share::DEFAULT_CODE_SERVER.to_owned(), name: String::new(), relay_only: false }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct UpdatesConfig {
    /// The release channel `ktrl update` follows: `stable` (default) or `dev`. Any other value makes the whole file invalid.
    pub channel: ktrlr_ops::core::update::UpdateChannel,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DriveConfig {
    /// The folder that holds `shared`, `workspaces/<name>` and `<owner>/<repo>`. Default: `drive` in the data home. `~` expands.
    pub root: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AgentWorkspacesConfig {
    /// The folder that holds `mcps.yaml`, `skills.yml` and one folder per workspace. Default: `workspaces` in the config home. `~` expands.
    pub root: Option<String>,
    /// This machine's command overrides from before plugins, keyed by a folder path (`~` expands) or a folder name. Read only to
    /// move them: at start the daemon writes each into `overrides` in `plugins.json` and takes it out of this file.
    pub external: BTreeMap<String, ExternalOverride>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalOverride {
    pub command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineEntry {
    /// The command that reaches this machine's `ktrl daemon stdio`, replacing the ssh command ktrl builds from core's target.
    /// Tests and odd setups use it; setting it also skips the ktrl install of `machine.add`.
    pub argv: Option<Vec<String>>,
}

/// Times in milliseconds. The defaults are the design's deadlines (remote-machines, Decision 7).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LinkConfig {
    /// Start the transport and receive hello.
    pub connect_ms: u64,
    /// Wait for the reply to a request.
    pub read_ms: u64,
    /// Write one line to the transport.
    pub write_ms: u64,
    /// Wait for a machine's rows when a list merges every machine's. A machine that does not answer in this time is listed from the hub's cache.
    pub list_ms: u64,
    /// Wait for the reply to a call that changes something on a machine.
    pub change_ms: u64,
    /// Without any line from the events stream for this long, the machine is offline.
    pub silence_ms: u64,
    /// The wait before each reconnect attempt; the last one repeats.
    pub backoff_ms: Vec<u64>,
}

impl Default for LinkConfig {
    fn default() -> Self {
        LinkConfig { connect_ms: 5_000, read_ms: 10_000, write_ms: 15_000, list_ms: 3_000, change_ms: 15_000, silence_ms: 60_000, backoff_ms: vec![1_000, 2_000, 5_000, 30_000] }
    }
}

impl LinkConfig {
    pub fn connect(&self) -> Duration {
        Duration::from_millis(self.connect_ms)
    }

    pub fn read(&self) -> Duration {
        Duration::from_millis(self.read_ms)
    }

    pub fn write(&self) -> Duration {
        Duration::from_millis(self.write_ms)
    }

    pub fn list(&self) -> Duration {
        Duration::from_millis(self.list_ms)
    }

    pub fn change(&self) -> Duration {
        Duration::from_millis(self.change_ms)
    }

    pub fn silence(&self) -> Duration {
        Duration::from_millis(self.silence_ms)
    }

    /// The wait after `failures` failed attempts in a row, counting from zero.
    pub fn backoff(&self, failures: usize) -> Duration {
        let last = self.backoff_ms.len().saturating_sub(1);
        Duration::from_millis(self.backoff_ms.get(failures.min(last)).copied().unwrap_or(30_000))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RepoEntry {
    pub remote: String,
    /// A local checkout of `remote`. `~` expands where it is used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// How sessions of this repository check it out when session.create names no `clone`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clone: Option<ktrlr_ops::agent::sessions::CloneStrategy>,
    /// Copy-on-write checkouts of this repository, per strategy; over the rules' `copy_on_write`.
    #[serde(default, skip_serializing_if = "ktrlr_ops::agent::sessions::CopyOnWrite::is_unset")]
    pub copy_on_write: ktrlr_ops::agent::sessions::CopyOnWrite,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            log: "info".into(),
            workspaces: Vec::new(),
            repos: Vec::new(),
            machines: BTreeMap::new(),
            link: LinkConfig::default(),
            agent_workspaces: AgentWorkspacesConfig::default(),
            rules: Vec::new(),
            agents: AgentsConfig::default(),
            drive: DriveConfig::default(),
            agent_wiring: BTreeMap::new(),
            max_idle_clones: DEFAULT_MAX_IDLE_CLONES,
            forges: BTreeMap::new(),
            tasks: TasksConfig::default(),
            user: None,
            plugins: PluginsConfig::default(),
            cloud: CloudConfig::default(),
            updates: UpdatesConfig::default(),
            ship: sessions::ship::ShipLayer::default(),
            share: ShareConfig::default(),
            push: PushConfig::default(),
        }
    }
}

/// Reads `daemon.json` in `home`. A missing file is the default config. A file
/// that cannot be read or parsed, has an unknown key or has an invalid `log`
/// filter returns `previous` and writes the reason to `daemon.error`; any other
/// outcome removes `daemon.error`.
pub fn load(home: &Path, previous: &Config) -> Config {
    load_with_error(home, previous).0
}

/// `load`, plus the reason when the file was refused.
pub fn load_with_error(home: &Path, previous: &Config) -> (Config, Option<String>) {
    match read(home) {
        Ok(config) => {
            crate::config_file::clear_error(&home.join(FILE), &home.join(ERROR_FILE));
            (config, None)
        }
        Err(reason) => {
            crate::config_file::write_error(&home.join(FILE), &home.join(ERROR_FILE), &reason);
            (previous.clone(), Some(reason))
        }
    }
}

/// Moves the `machines.<from>` key of `daemon.json` text to `machines.<to>`, byte for byte except the key.
/// Returns `None` when the text has no entry for `from`.
/// A `machines.<to>` entry that already exists is an error, because one of the two would be lost.
pub fn renamed_machine_key(text: &str, from: &str, to: &str) -> Result<Option<String>, String> {
    let keys = machine_key_spans(text).ok_or("daemon.json is not valid JSON")?;
    let Some((_, span)) = keys.iter().find(|(key, _)| key == from) else { return Ok(None) };
    if keys.iter().any(|(key, _)| key == to) {
        return Err(format!("daemon.json already has machines.{to}"));
    }
    let key = serde_json::to_string(to).expect("a string is JSON");
    Ok(Some(format!("{}{key}{}", &text[..span.start], &text[span.end..])))
}

/// The keys of the top-level `machines` object, each with the byte range of its quoted text.
fn machine_key_spans(text: &str) -> Option<Vec<(String, std::ops::Range<usize>)>> {
    let mut scan = Scan { bytes: text.as_bytes(), at: 0 };
    let mut found = Vec::new();
    scan.object(&mut |scan, key, _| {
        if key == "machines" && scan.peek()? == b'{' {
            scan.object(&mut |scan, key, span| {
                found.push((key, span));
                scan.skip_value()
            })
        } else {
            scan.skip_value()
        }
    })?;
    Some(found)
}

struct Scan<'a> {
    bytes: &'a [u8],
    at: usize,
}

type Member<'f> = &'f mut dyn FnMut(&mut Scan, String, std::ops::Range<usize>) -> Option<()>;

impl Scan<'_> {
    fn peek(&mut self) -> Option<u8> {
        while self.bytes.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
        self.bytes.get(self.at).copied()
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        (self.peek()? == byte).then(|| self.at += 1)
    }

    fn string(&mut self) -> Option<(String, std::ops::Range<usize>)> {
        self.expect(b'"')?;
        let start = self.at - 1;
        while let Some(&b) = self.bytes.get(self.at) {
            self.at += 1;
            match b {
                b'\\' => self.at += 1,
                b'"' => {
                    let span = start..self.at;
                    let key = serde_json::from_slice(&self.bytes[span.clone()]).ok()?;
                    return Some((key, span));
                }
                _ => {}
            }
        }
        None
    }

    /// Walks an object and calls `member` with the scan at the start of each value. `member` must consume the value.
    fn object(&mut self, member: Member) -> Option<()> {
        self.expect(b'{')?;
        if self.peek()? == b'}' {
            self.at += 1;
            return Some(());
        }
        loop {
            let (key, span) = self.string()?;
            self.expect(b':')?;
            self.peek()?;
            member(self, key, span)?;
            match self.peek()? {
                b',' => self.at += 1,
                b'}' => {
                    self.at += 1;
                    return Some(());
                }
                _ => return None,
            }
        }
    }

    fn skip_value(&mut self) -> Option<()> {
        match self.peek()? {
            b'"' => self.string().map(|_| ()),
            b'{' => self.object(&mut |scan, _, _| scan.skip_value()),
            b'[' => {
                self.at += 1;
                if self.peek()? == b']' {
                    self.at += 1;
                    return Some(());
                }
                loop {
                    self.skip_value()?;
                    match self.peek()? {
                        b',' => self.at += 1,
                        b']' => {
                            self.at += 1;
                            return Some(());
                        }
                        _ => return None,
                    }
                }
            }
            _ => {
                let start = self.at;
                while self.bytes.get(self.at).is_some_and(|b| !matches!(b, b',' | b'}' | b']') && !b.is_ascii_whitespace()) {
                    self.at += 1;
                }
                (self.at > start).then_some(())
            }
        }
    }
}

fn read(home: &Path) -> Result<Config, String> {
    let path = home.join(FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => {
            saw_the_file(home);
            text
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    parse(&text, &path)
}

/// Serializes the daemon's own writes to `daemon.json` with each other and with the watcher's reload, so neither
/// applies a config the other has already replaced. The writes to `plugins.json` take it too, so one lock orders every write to a
/// file in the config home that the person also edits.
static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Holds the lock of the daemon's own config writes. Do not call `write_key` or `write_keys` while holding it: they take it themselves.
pub(crate) fn writing() -> std::sync::MutexGuard<'static, ()> {
    crate::lock(&WRITES)
}

/// The config an op wrote to `daemon.json` and applied, by config home, until the home's watcher next reads the file. The
/// daemon runs that config, so a read that finds the file put back to what the watcher last passed on still applies it.
/// Keyed by home, because tests run many daemons in one process.
static OP_WRITTEN: std::sync::Mutex<BTreeMap<PathBuf, Config>> = std::sync::Mutex::new(BTreeMap::new());

fn op_written() -> std::sync::MutexGuard<'static, BTreeMap<PathBuf, Config>> {
    crate::lock(&OP_WRITTEN)
}

/// Sets the top-level `key` of `daemon.json` in `home` to `value` and returns the config the file now holds.
/// The rest of the file stays byte for byte. A result the daemon would refuse is not written, so an op can never leave
/// the file invalid. Written in place, not through a temporary file: a file the person made read-only stays unchanged.
/// `apply` gets the new config before the watcher can reload, so the op's caller sees its own change at once. The
/// watcher then applies the change again and sends `config.changed` as for a hand edit.
pub fn write_key(home: &Path, key: &str, value: &serde_json::Value, apply: impl FnOnce(&Config)) -> Result<Config, String> {
    write_keys(home, &[(key, value.clone())], apply)
}

/// `write_key` for several top-level keys in one read, validation and write, so a refused result leaves the file as it
/// was and an op that changes more than one key never leaves half of them.
pub fn write_keys(home: &Path, entries: &[(&str, serde_json::Value)], apply: impl FnOnce(&Config)) -> Result<Config, String> {
    write_text(
        home,
        |mut next, path| {
            for (key, value) in entries {
                next = with_key(&next, key, value).map_err(|reason| format!("{}: {reason}", path.display()))?;
            }
            Ok(next)
        },
        apply,
    )
}

/// Sets `fields` inside the object at top-level `key` and keeps the object's other fields as the file has them. The read of the
/// object and the write happen under the writers' lock, so two ops that set different fields both land, which a read before the lock
/// and a write of the whole object would not do.
pub fn merge_fields(home: &Path, key: &str, fields: serde_json::Map<String, serde_json::Value>, apply: impl FnOnce(&Config)) -> Result<Config, String> {
    write_text(
        home,
        |text, path| {
            let mut merged = match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(serde_json::Value::Object(mut file)) => match file.remove(key) {
                    Some(serde_json::Value::Object(section)) => section,
                    None | Some(serde_json::Value::Null) => serde_json::Map::new(),
                    Some(_) => return Err(format!("{}: {key} is not an object", path.display())),
                },
                _ if text.trim().is_empty() => serde_json::Map::new(),
                _ => return Err(format!("{}: not a JSON object", path.display())),
            };
            merged.extend(fields);
            with_key(&text, key, &serde_json::Value::Object(merged)).map_err(|reason| format!("{}: {reason}", path.display()))
        },
        apply,
    )
}

fn write_text(home: &Path, edit: impl FnOnce(String, &Path) -> Result<String, String>, apply: impl FnOnce(&Config)) -> Result<Config, String> {
    let _writing = crate::lock(&WRITES);
    let path = home.join(FILE);
    let text = match read_past_a_save(home) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let next = edit(text, &path)?;
    let config = parse(&next, &path)?;
    fs::create_dir_all(home).map_err(|e| format!("cannot create {}: {e}", home.display()))?;
    fs::write(&path, next).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    saw_the_file(home);
    op_written().insert(home.to_path_buf(), config.clone());
    apply(&config);
    Ok(config)
}

/// How long an op waits for an empty or missing `daemon.json` to come back before it starts from `{}`, as long as the watcher waits
/// before it reports an empty file (`config-watch`'s `STAT_EVERY`).
const SAVE_GRACE: Duration = Duration::from_secs(1);

/// The config homes whose `daemon.json` this daemon has read or written. Keyed by home, because tests run many daemons in one process.
static SEEN: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

fn saw_the_file(home: &Path) {
    crate::lock(&SEEN).insert(home.to_path_buf());
}

/// `daemon.json` in `home`, read again for up to `SAVE_GRACE` while a save may be in progress. An editor that saves in place empties the
/// file before it writes it, and one that saves by rename (vim's default) has a moment with no file. An op that took either moment for an
/// empty config would write `{}` plus its key, and the editor's write or the op's then replaces the other. A file that stays empty or missing
/// is so on purpose. A missing file waits only when this daemon has seen it before, so the first write to a new home costs nothing.
pub(crate) fn read_past_a_save(home: &Path) -> io::Result<String> {
    let path = home.join(FILE);
    let missing_may_come_back = crate::lock(&SEEN).contains(home);
    let gives_up = std::time::Instant::now() + SAVE_GRACE;
    loop {
        let read = fs::read_to_string(&path);
        let mid_save = match &read {
            Ok(text) => text.trim().is_empty(),
            Err(e) => missing_may_come_back && e.kind() == io::ErrorKind::NotFound,
        };
        if !mid_save || std::time::Instant::now() >= gives_up {
            if read.is_ok() {
                saw_the_file(home);
            }
            return read;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Moves `agents.views` of `daemon.json` in `home`, which v0.1.198 to v0.1.203 wrote, to `agents.open_in`. Its one
/// value, `conversation`, offered the conversation view; it now opens new agents there, the nearest meaning. An entry
/// `open_in` already has wins. Answers whether the file changed.
pub fn move_agent_views(home: &Path) -> Result<bool, String> {
    let path = home.join(FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let Ok(serde_json::Value::Object(mut file)) = serde_json::from_str::<serde_json::Value>(&text) else { return Ok(false) };
    let Some(serde_json::Value::Object(agents)) = file.get_mut("agents") else { return Ok(false) };
    let Some(serde_json::Value::Object(views)) = agents.remove("views") else { return Ok(false) };
    let open_in = agents.entry("open_in").or_insert_with(|| serde_json::Value::Object(Default::default()));
    if let Some(open_in) = open_in.as_object_mut() {
        for (program, view) in views {
            open_in.entry(program).or_insert(view);
        }
    }
    let agents = serde_json::Value::Object(agents.clone());
    write_key(home, "agents", &agents, |_| {})?;
    Ok(true)
}

/// `daemon.json` text with the top-level `key` set to `value`, every other byte as it was. A missing key goes last,
/// indented like the keys around it.
pub fn with_key(text: &str, key: &str, value: &serde_json::Value) -> Result<String, String> {
    let text = if text.trim().is_empty() { "{}\n" } else { text };
    let mut scan = Scan { bytes: text.as_bytes(), at: 0 };
    let mut found = None;
    let mut first_key = None;
    let mut last_end = None;
    scan.object(&mut |scan, member, span| {
        first_key.get_or_insert(span.start);
        let start = scan.at;
        scan.skip_value()?;
        if member == key {
            found = Some(start..scan.at);
        }
        last_end = Some(scan.at);
        Some(())
    })
    .ok_or("not a JSON object")?;
    let indent = first_key.map_or_else(|| "  ".to_owned(), |at| text[..at].rsplit('\n').next().unwrap_or("").to_owned());
    let indent = if indent.trim().is_empty() && !indent.is_empty() { indent } else { "  ".to_owned() };
    let rendered = serde_json::to_string_pretty(value).expect("a JSON value renders").replace('\n', &format!("\n{indent}"));
    let key_json = serde_json::to_string(key).expect("a string is JSON");
    Ok(match (found, last_end) {
        (Some(span), _) => format!("{}{rendered}{}", &text[..span.start], &text[span.end..]),
        (None, Some(end)) => format!("{},\n{indent}{key_json}: {rendered}{}", &text[..end], &text[end..]),
        (None, None) => {
            let open = text.find('{').expect("an object starts with {");
            let close = text.rfind('}').expect("an object ends with }");
            format!("{}{{\n{indent}{key_json}: {rendered}\n}}{}", &text[..open], &text[close + 1..])
        }
    })
}

fn parse(text: &str, path: &Path) -> Result<Config, String> {
    let mut config: Config = serde_json::from_str(text).map_err(|e| format!("{}: {e}", path.display()))?;
    // The checks below trim, and the clients that dial these addresses do not.
    config.share.relay = config.share.relay.trim().to_owned();
    config.share.code_server = config.share.code_server.trim().to_owned();
    config.share.name = config.share.name.trim().to_owned();
    // An older ktrl stored such a name. An error here would drop every other setting too.
    if ::share::wire::is_blank(&config.share.name) {
        config.share.name.clear();
    }
    config.push.relay = config.push.relay.trim().trim_end_matches('/').to_owned();
    EnvFilter::try_new(&config.log).map_err(|e| format!("{}: invalid log filter {:?}: {e}", path.display(), config.log))?;
    if let Some(i) = config.repos.iter().position(|r| r.remote.trim().is_empty()) {
        return Err(format!("{}: repos[{i}] has an empty remote", path.display()));
    }
    for (name, machine) in &config.machines {
        if !ktrlr_ops::core::machines::valid_machine_name(name) {
            return Err(format!("{}: machines.{name:?} is not a machine name", path.display()));
        }
        if let Some(argv) = &machine.argv
            && argv.first().is_none_or(|program| program.trim().is_empty())
        {
            return Err(format!("{}: machines.{name}.argv needs a program", path.display()));
        }
    }
    let link = &config.link;
    if [link.connect_ms, link.read_ms, link.write_ms, link.silence_ms].contains(&0) || link.backoff_ms.is_empty() || link.backoff_ms.contains(&0) {
        return Err(format!("{}: link times must be above zero, and backoff_ms needs at least one", path.display()));
    }
    validate_agent_workspaces(&config.agent_workspaces).map_err(|reason| format!("{}: {reason}", path.display()))?;
    if let Some(user) = &config.user {
        ktrlr_ops::core::user::check_user(user).map_err(|reason| format!("{}: user: {reason}", path.display()))?;
    }
    if let Some(root) = &config.drive.root
        && !crate::paths::expand_home(root).is_absolute()
    {
        return Err(format!("{}: drive.root {root:?} must be an absolute path or start with ~", path.display()));
    }
    if let Some(dir) = &config.plugins.installed
        && !crate::paths::expand_home(dir.trim()).is_absolute()
    {
        return Err(format!("{}: plugins.installed {dir:?} must be an absolute path or start with ~", path.display()));
    }
    crate::rules::validate(&config.rules, &config.agents).map_err(|reason| format!("{}: {reason}", path.display()))?;
    config.ship.check().map_err(|reason| format!("{}: ship.{reason}", path.display()))?;
    for (agent, wiring) in &config.agent_wiring {
        check_wiring(agent, *wiring).map_err(|reason| format!("{}: {reason}", path.display()))?;
    }
    for (host, forge) in &config.forges {
        if host.trim().is_empty() {
            return Err(format!("{}: forges has an empty host", path.display()));
        }
        crate::forge::Forge::parse(forge).map_err(|reason| format!("{}: forges.{host}: {reason}", path.display()))?;
    }
    config.tasks.archive_after().map_err(|reason| format!("{}: {reason}", path.display()))?;
    if let Some(url) = &config.cloud.url {
        check_cloud_url(url).map_err(|reason| format!("{}: cloud.url: {reason}", path.display()))?;
    }
    ktrlr_ops::agent::share::check_relay_url(&config.share.relay).map_err(|reason| format!("{}: share.relay: {reason}", path.display()))?;
    ktrlr_ops::agent::share::check_code_server_url(&config.share.code_server).map_err(|reason| format!("{}: share.code_server: {reason}", path.display()))?;
    if !config.share.name.is_empty() && ::share::wire::clean_name(&config.share.name).is_none() {
        return Err(format!("{}: share.name: one to 64 characters, with no control or text-direction characters", path.display()));
    }
    if !config.push.relay.is_empty() {
        check_push_relay(&config.push.relay).map_err(|reason| format!("{}: push.relay: {reason}", path.display()))?;
    }
    if let Some(file) = &config.cloud.token_file
        && !crate::paths::expand_home(file).is_absolute()
    {
        return Err(format!("{}: cloud.token_file {file:?} must be an absolute path or start with ~", path.display()));
    }
    Ok(config)
}

fn validate_agent_workspaces(settings: &AgentWorkspacesConfig) -> Result<(), String> {
    if let Some(root) = &settings.root
        && !crate::paths::expand_home(root).is_absolute()
    {
        return Err(format!("agent_workspaces.root {root:?} must be an absolute path or start with ~"));
    }
    for (key, entry) in &settings.external {
        if key.trim().is_empty() {
            return Err("agent_workspaces.external has an empty key".into());
        }
        if let Some(command) = &entry.command {
            ::workspaces::template::parse(command).map_err(|e| format!("agent_workspaces.external.{key}.command: {e}"))?;
        }
    }
    Ok(())
}

pub use crate::config_file::Watch;

/// Watches `home` (created when missing) and calls `on_change` with the config
/// after each change to `daemon.json`, starting from `initial` (and its
/// `initial_error`) as the last good config. The reason is passed when the edit
/// was refused (the config is then the last good one).
///
/// Returns at once: on macOS notify's `watch` starts a new FSEvents stream and
/// waits for fseventsd's answer, which takes seconds when fseventsd is busy, and the
/// daemon must not wait for that before it serves. The reload thread sets the
/// watch up, then reads the file again, so an edit made before the watch was
/// live still applies.
///
/// `on_change` runs once per change: a read that finds the config and error it last passed on calls nothing, so one edit
/// seen by the stat check and again by a late file event is one `config.changed`.
pub fn watch(home: &Path, file_events: bool, initial: Config, initial_error: Option<String>, on_change: impl Fn(Config, Option<String>) + Send + 'static) -> io::Result<Watch> {
    fs::create_dir_all(home)?;
    let mut reload = reloader(home, initial, initial_error, on_change);
    crate::config_file::start("daemon-config-watch", home, FILE, file_events, move || {
        reload();
        true
    })
}

/// One read of `daemon.json` in `home`, which calls `on_change` when it finds a change from what it last passed on, or a config
/// other than the one an op applied since.
fn reloader<F: Fn(Config, Option<String>)>(home: &Path, initial: Config, initial_error: Option<String>, on_change: F) -> impl FnMut() + use<F> {
    let home = home.to_path_buf();
    let mut current = initial;
    let mut current_error = initial_error;
    move || {
        // Read and apply under the lock an op holds while it writes and applies: a read from before an op's
        // write, applied after the op applied its own, would put the old config back until the next reload.
        let _no_op_write = crate::lock(&WRITES);
        let op_applied = op_written().remove(&home);
        let (next, error) = load_with_error(&home, &current);
        let runs_another = op_applied.is_some_and(|applied| applied != next);
        if !runs_another && next == current && error == current_error {
            return;
        }
        current = next;
        current_error = error.clone();
        on_change(current.clone(), error);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, mpsc};
    use test_support::wait_for;

    use super::*;

    #[test]
    fn one_edit_read_twice_is_one_change_and_a_file_put_back_after_an_op_write_applies() {
        let home = tempfile::tempdir().unwrap();
        write_key(home.path(), "max_idle_clones", &serde_json::json!(1), |_| {}).unwrap();
        let (initial, error) = load_with_error(home.path(), &Config::default());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        let mut reload = reloader(home.path(), initial, error, move |config, error| record.lock().unwrap().push((config.max_idle_clones, error.is_some())));
        let changes = || seen.lock().unwrap().clone();
        reload();
        assert_eq!(changes(), [], "an op wrote the config the watch started from, as a daemon's start does");

        write(home.path(), r#"{"max_idle_clones": 2}"#);
        reload();
        reload();
        assert_eq!(changes(), [(2, false)], "the stat check and a late file event for one edit are one change");

        write(home.path(), "{");
        reload();
        reload();
        assert_eq!(changes(), [(2, false), (2, true)], "a refused edit is one change, keeping the last good config");
        write(home.path(), r#"{"max_idle_clones": 2}"#);
        reload();
        assert_eq!(changes().len(), 3, "the fix of a refused edit is a change, with the same config");

        write_key(home.path(), "max_idle_clones", &serde_json::json!(5), |_| {}).unwrap();
        write(home.path(), r#"{"max_idle_clones": 2}"#);
        reload();
        assert_eq!(changes().last(), Some(&(2, false)), "the op applied 5 itself, so the file put back to 2 applies again");
        assert_eq!(changes().len(), 4);
        reload();
        assert_eq!(changes().len(), 4);
    }

    #[test]
    fn with_key_replaces_one_value_and_keeps_every_other_byte() {
        let text = "{\n    \"log\": \"debug\",\n    \"workspaces\": [\"~/old\"],   \n    \"drive\": {}\n}\n";
        let next = with_key(text, "workspaces", &serde_json::json!(["~/code", "~/src"])).unwrap();
        assert_eq!(next, "{\n    \"log\": \"debug\",\n    \"workspaces\": [\n      \"~/code\",\n      \"~/src\"\n    ],   \n    \"drive\": {}\n}\n");
    }

    #[test]
    fn with_key_adds_a_missing_key_last_with_the_files_indent() {
        let next = with_key("{\n\t\"log\": \"info\"\n}\n", "workspaces", &serde_json::json!(["~/code"])).unwrap();
        assert_eq!(next, "{\n\t\"log\": \"info\",\n\t\"workspaces\": [\n\t  \"~/code\"\n\t]\n}\n");
        assert_eq!(with_key("", "workspaces", &serde_json::json!([])).unwrap(), "{\n  \"workspaces\": []\n}\n");
        assert_eq!(with_key(" {} ", "log", &serde_json::json!("info")).unwrap(), " {\n  \"log\": \"info\"\n} ");
        assert!(with_key("[1]", "log", &serde_json::json!("info")).is_err());
    }

    #[test]
    fn write_key_refuses_a_result_the_daemon_would_not_load() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), "{\"log\": \"info\"}");
        let config = write_key(home.path(), "workspaces", &serde_json::json!(["~/code"]), |_| {}).unwrap();
        assert_eq!(config.workspaces, ["~/code"]);
        let err = write_key(home.path(), "drive", &serde_json::json!({"root": "relative"}), |_| {}).unwrap_err();
        assert!(err.contains("drive.root"), "{err}");
        let err = write_key(home.path(), "no_such_key", &serde_json::json!(1), |_| {}).unwrap_err();
        assert!(err.contains("no_such_key"), "{err}");
        assert_eq!(fs::read_to_string(home.path().join(FILE)).unwrap(), "{\"log\": \"info\",\n  \"workspaces\": [\n    \"~/code\"\n  ]}");
    }

    #[test]
    fn agent_wiring_parses_and_what_an_agent_cannot_take_is_an_error() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), r#"{"agent_wiring": {"claude": {"mcp": true, "skills": true}, "codex": {"mcp": true}, "pi": {"skills": true}}}"#);
        let (config, error) = load_with_error(home.path(), &Config::default());
        assert_eq!(error, None);
        assert_eq!(config.agent_wiring["codex"], AgentWiring { mcp: true, skills: false });
        for bad in [r#"{"agent_wiring": {"codex": {"skills": true}}}"#, r#"{"agent_wiring": {"pi": {"mcp": true}}}"#, r#"{"agent_wiring": {"goose": {}}}"#] {
            write(home.path(), bad);
            assert!(load_with_error(home.path(), &Config::default()).1.is_some_and(|e| e.contains("agent_wiring")), "{bad}");
        }
    }

    #[test]
    fn a_reload_that_read_before_an_op_wrote_never_applies_after_it() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), "{}");
        let applied = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
        let (started, reloading) = mpsc::channel();
        let record = applied.clone();
        let _watch = watch(home.path(), true, Config::default(), None, move |config, _| {
            let _ = started.send(());
            // A slow reload, so the op's write lands while it runs.
            std::thread::sleep(Duration::from_millis(300));
            record.lock().unwrap().push(config.workspaces);
        })
        .unwrap();
        write(home.path(), r#"{"workspaces": ["~/hand"]}"#);
        reloading.recv_timeout(Duration::from_secs(60)).expect("the watcher reloads the hand edit");
        let record = applied.clone();
        write_key(home.path(), "workspaces", &serde_json::json!(["~/op"]), |c| record.lock().unwrap().push(c.workspaces.clone())).unwrap();
        wait_for("the watcher to apply the op's write", || applied.lock().unwrap().iter().filter(|w| *w == &["~/op"]).count() >= 2);
        let applied = applied.lock().unwrap().clone();
        let op = applied.iter().position(|w| w == &["~/op"]).unwrap();
        assert!(applied[op..].iter().all(|w| w == &["~/op"]), "the hand edit came back after the op: {applied:?}");
    }

    #[test]
    fn write_keys_sets_every_key_in_one_write_or_none() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), "{\"log\": \"info\"}");
        let mut applied = 0;
        let config = write_keys(home.path(), &[("workspaces", serde_json::json!(["~/a"])), ("drive", serde_json::json!({"root": "~/d"}))], |_| applied += 1).unwrap();
        assert_eq!((config.workspaces, config.drive.root.as_deref(), applied), (vec!["~/a".to_owned()], Some("~/d"), 1));
        let before = fs::read_to_string(home.path().join(FILE)).unwrap();
        let err = write_keys(home.path(), &[("workspaces", serde_json::json!(["~/b"])), ("drive", serde_json::json!({"root": "relative"}))], |_| applied += 1).unwrap_err();
        assert!(err.contains("drive.root"), "{err}");
        assert_eq!((fs::read_to_string(home.path().join(FILE)).unwrap(), applied), (before, 1));
    }

    #[test]
    fn merge_fields_keeps_the_fields_another_write_set() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), "{\"log\": \"info\", \"share\": {\"name\": \"Ann\"}}");
        let fields = |key: &str, value: serde_json::Value| std::iter::once((key.to_owned(), value)).collect::<serde_json::Map<_, _>>();
        merge_fields(home.path(), "share", fields("relay_only", serde_json::json!(true)), |_| {}).unwrap();
        let config = merge_fields(home.path(), "share", fields("enabled", serde_json::json!(true)), |_| {}).unwrap();
        assert_eq!((config.share.name.as_str(), config.share.relay_only, config.share.enabled), ("Ann", true, true));
        write(home.path(), "{\"log\": \"info\"}");
        let config = merge_fields(home.path(), "share", fields("name", serde_json::json!("Bo")), |_| {}).unwrap();
        assert_eq!(config.share.name, "Bo");
        write(home.path(), "{\"share\": null}");
        assert_eq!(merge_fields(home.path(), "share", fields("name", serde_json::json!("Cy")), |_| {}).unwrap().share.name, "Cy");
        write(home.path(), "{\"share\": 3}");
        assert!(merge_fields(home.path(), "share", fields("name", serde_json::json!("Bo")), |_| {}).unwrap_err().contains("share is not an object"));
    }

    #[test]
    fn two_threads_merging_different_fields_both_land() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), "{}");
        let fields = |key: &str, value: serde_json::Value| std::iter::once((key.to_owned(), value)).collect::<serde_json::Map<_, _>>();
        std::thread::scope(|scope| {
            for round in 0..25 {
                let (a, b) = (fields("name", serde_json::json!(format!("n{round}"))), fields("relay_only", serde_json::json!(round % 2 == 0)));
                let (first, second) = (scope.spawn(|| merge_fields(home.path(), "share", a, |_| {}).unwrap()), scope.spawn(|| merge_fields(home.path(), "share", b, |_| {}).unwrap()));
                first.join().unwrap();
                second.join().unwrap();
                let text = fs::read_to_string(home.path().join(FILE)).unwrap();
                let file: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!((&file["share"]["name"], &file["share"]["relay_only"]), (&serde_json::json!(format!("n{round}")), &serde_json::json!(round % 2 == 0)), "{text}");
            }
        });
    }

    #[test]
    fn a_write_while_an_editor_replaces_the_file_keeps_the_saved_file() {
        let home = tempfile::tempdir().unwrap();
        let saved = r#"{"log": "debug", "share": {"name": "Ann"}}"#;
        write(home.path(), saved);
        load(home.path(), &Config::default());
        fs::remove_file(home.path().join(FILE)).unwrap();
        let path = home.path().join(FILE);
        let editor = std::thread::spawn(move || {
            // timing: the op must read while the editor has moved the old file away and not yet made the new one.
            std::thread::sleep(Duration::from_millis(50));
            fs::write(path, saved).unwrap();
        });
        write_keys(home.path(), &[("workspaces", serde_json::json!(["~/op"]))], |_| {}).unwrap();
        editor.join().unwrap();
        let config = load(home.path(), &Config::default());
        assert_eq!((config.log.as_str(), config.workspaces.as_slice()), ("debug", ["~/op".to_owned()].as_slice()), "the op's write or the saved file was lost");
    }

    #[test]
    fn an_op_right_after_the_daemon_starts_waits_for_a_file_saved_by_rename() {
        let root = tempfile::tempdir().unwrap();
        let home = ktrlr_proto::Paths::under(root.path()).config_home;
        fs::create_dir_all(&home).unwrap();
        let saved = r#"{"log": "debug"}"#;
        write(&home, saved);
        let daemon = crate::Daemon::open_for_test(root.path());
        fs::remove_file(home.join(FILE)).unwrap();
        let path = home.join(FILE);
        let editor = std::thread::spawn(move || {
            // timing: the op must read while the editor has moved the old file away and not yet made the new one.
            std::thread::sleep(Duration::from_millis(50));
            fs::write(path, saved).unwrap();
        });
        write_key(&daemon.inner.options.paths.config_home, "workspaces", &serde_json::json!(["~/op"]), |_| {}).unwrap();
        editor.join().unwrap();
        let config = load(&home, &Config::default());
        assert_eq!((config.log.as_str(), config.workspaces.as_slice()), ("debug", ["~/op".to_owned()].as_slice()), "the start read counts as seeing the file");
    }

    #[test]
    fn a_missing_file_waits_only_in_a_home_whose_file_this_daemon_has_seen() {
        let (seen, fresh) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        write(seen.path(), r#"{"log": "debug"}"#);
        load(seen.path(), &Config::default());
        let started = std::time::Instant::now();
        assert_eq!(read_past_a_save(fresh.path()).unwrap_err().kind(), io::ErrorKind::NotFound);
        // timing: a new home must not wait out SAVE_GRACE, though another home's file was seen. Timed without the writers' lock,
        // which other tests hold.
        assert!(started.elapsed() < SAVE_GRACE, "a new home waited {:?}", started.elapsed());
        let config = write_key(fresh.path(), "workspaces", &serde_json::json!(["~/new"]), |_| {}).unwrap();
        assert_eq!(config.workspaces, ["~/new"]);

        fs::remove_file(seen.path().join(FILE)).unwrap();
        let config = write_key(seen.path(), "workspaces", &serde_json::json!(["~/again"]), |_| {}).unwrap();
        assert_eq!((config.log.as_str(), config.workspaces.as_slice()), ("info", ["~/again".to_owned()].as_slice()), "a file deleted on purpose still takes the write");
        assert_eq!(fs::read_to_string(seen.path().join(FILE)).unwrap(), "{\n  \"workspaces\": [\n    \"~/again\"\n  ]\n}\n");
    }

    /// An editor that saves in place: it empties the file, then writes the whole text a moment later.
    fn save_in_place(home: &Path, text: &'static str) -> std::thread::JoinHandle<()> {
        write(home, "");
        let path = home.join(FILE);
        std::thread::spawn(move || {
            // timing: the op must read the file while it is empty, between the editor's truncate and its write.
            std::thread::sleep(Duration::from_millis(50));
            fs::write(path, text).unwrap();
        })
    }

    #[test]
    fn a_write_during_an_editors_save_keeps_the_saved_file() {
        let home = tempfile::tempdir().unwrap();
        let saved = r#"{"log": "debug", "share": {"name": "Ann"}}"#;
        let editor = save_in_place(home.path(), saved);
        write_keys(home.path(), &[("workspaces", serde_json::json!(["~/op"]))], |_| {}).unwrap();
        editor.join().unwrap();
        let config = load(home.path(), &Config::default());
        assert_eq!((config.log.as_str(), config.share.name.as_str(), config.workspaces.as_slice()), ("debug", "Ann", ["~/op".to_owned()].as_slice()));

        let editor = save_in_place(home.path(), saved);
        let fields = std::iter::once(("relay_only".to_owned(), serde_json::json!(true))).collect();
        merge_fields(home.path(), "share", fields, |_| {}).unwrap();
        editor.join().unwrap();
        let config = load(home.path(), &Config::default());
        assert_eq!((config.log.as_str(), config.share.name.as_str(), config.share.relay_only), ("debug", "Ann", true));
    }

    #[test]
    fn a_write_to_a_file_that_stays_empty_starts_from_nothing() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), "");
        let config = write_key(home.path(), "workspaces", &serde_json::json!(["~/code"]), |_| {}).unwrap();
        assert_eq!(config.workspaces, ["~/code"]);
        assert_eq!(fs::read_to_string(home.path().join(FILE)).unwrap(), "{\n  \"workspaces\": [\n    \"~/code\"\n  ]\n}\n");
    }

    #[test]
    fn write_key_creates_a_missing_file() {
        let home = tempfile::tempdir().unwrap();
        let config = write_key(&home.path().join("fresh"), "workspaces", &serde_json::json!(["~/code"]), |_| {}).unwrap();
        assert_eq!(config.workspaces, ["~/code"]);
    }

    fn write(home: &Path, text: &str) {
        fs::write(home.join(FILE), text).unwrap();
    }

    fn error_file(home: &Path) -> Option<String> {
        fs::read_to_string(home.join(ERROR_FILE)).ok()
    }

    #[test]
    fn a_missing_file_is_the_default_and_clears_a_stale_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(ERROR_FILE), "old").unwrap();
        assert_eq!(load(dir.path(), &Config { log: "debug".into(), ..Config::default() }), Config::default());
        assert_eq!(error_file(dir.path()), None);
    }

    #[test]
    fn a_bad_file_keeps_the_previous_config_and_writes_the_reason() {
        for (text, reason) in [("{ nope", "daemon.json"), (r#"{"logg": "debug"}"#, "logg"), (r#"{"log": "info,foo=notalevel"}"#, "invalid log filter")] {
            let dir = tempfile::tempdir().unwrap();
            write(dir.path(), text);
            let previous = Config { log: "debug".into(), ..Config::default() };
            assert_eq!(load(dir.path(), &previous), previous, "{text}");
            assert!(error_file(dir.path()).unwrap().contains(reason), "{text}");
        }
    }

    #[test]
    fn a_valid_file_applies_and_removes_the_error() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "{ nope");
        load(dir.path(), &Config::default());
        write(dir.path(), r#"{"log": "ktrlr_daemon=debug"}"#);
        assert_eq!(load(dir.path(), &Config::default()).log, "ktrlr_daemon=debug");
        assert_eq!(error_file(dir.path()), None);
    }

    #[test]
    fn cloud_urls_must_be_https_or_loopback_http() {
        for good in ["https://cloud.example.com", "https://cloud.example.com:8443/", "http://localhost:8080", "http://127.0.0.1:9", "http://[::1]:80"] {
            assert!(check_cloud_url(good).is_ok(), "{good}");
        }
        for bad in [
            "http://cloud.example.com",
            "ftp://x",
            "cloud.example.com",
            "https://",
            "http://localhost.evil.com",
            "http://127.0.0.1:80@evil.com",
            "http://[::1]:80@evil.com",
            "http://localhost:1@evil.com",
            "https://me:secret@cloud.example.com",
        ] {
            assert!(check_cloud_url(bad).is_err(), "{bad}");
        }
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), r#"{"cloud": {"url": "http://cloud.example.com"}}"#);
        assert!(load_with_error(dir.path(), &Config::default()).1.unwrap().contains("cloud.url"));
        write(dir.path(), r#"{"cloud": {"token_file": "relative/token"}}"#);
        assert!(load_with_error(dir.path(), &Config::default()).1.unwrap().contains("cloud.token_file"));
        write(dir.path(), r#"{"cloud": {"url": "https://cloud.example.com/"}}"#);
        let (config, error) = load_with_error(dir.path(), &Config::default());
        assert_eq!((config.cloud.base_url().as_deref(), error), (Some("https://cloud.example.com"), None));
        assert_eq!(config.cloud.token_path(dir.path()), dir.path().join("cloud-token"));
    }

    #[test]
    fn workspaces_and_repos_parse() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), r#"{"workspaces": ["~/code"], "repos": [{"remote": "git@github.com:acme/app.git", "path": "~/src/app"}, {"remote": "https://example.com/x.git"}]}"#);
        let config = load(dir.path(), &Config::default());
        assert_eq!(config.workspaces, ["~/code"]);
        assert_eq!(
            config.repos,
            [
                RepoEntry { remote: "git@github.com:acme/app.git".into(), path: Some("~/src/app".into()), clone: None, copy_on_write: Default::default() },
                RepoEntry { remote: "https://example.com/x.git".into(), path: None, clone: None, copy_on_write: Default::default() }
            ]
        );
        assert_eq!(error_file(dir.path()), None);
    }

    #[test]
    fn a_repo_without_a_remote_is_an_error() {
        for text in [r#"{"repos": [{"remote": " "}]}"#, r#"{"repos": [{"path": "/x"}]}"#, r#"{"repos": [{"remote": "a:b/c", "branch": "x"}]}"#] {
            let dir = tempfile::tempdir().unwrap();
            write(dir.path(), text);
            assert_eq!(load(dir.path(), &Config::default()), Config::default(), "{text}");
            assert!(error_file(dir.path()).is_some(), "{text}");
        }
    }

    #[test]
    fn a_machine_key_moves_and_the_rest_of_the_text_stays_as_written() {
        let text = "{\n  \"log\": \"debug\",\n  \"machines\": {\n    \"box\": { \"argv\": [\"ssh\", \"a \\\"b\\\" box\"] },\n    \"other\": {}\n  },\n  \"repos\": [{\"remote\": \"box\"}]\n}\n";
        let moved = renamed_machine_key(text, "box", "crate").unwrap().unwrap();
        assert_eq!(moved, text.replacen("\"box\": {", "\"crate\": {", 1));
        assert_eq!(renamed_machine_key(text, "gone", "crate"), Ok(None));
        assert!(renamed_machine_key(text, "box", "other").is_err());
        assert_eq!(renamed_machine_key(r#"{"log": "info"}"#, "box", "crate"), Ok(None));
        assert_eq!(renamed_machine_key(r#"{"repos": [{"machines": {"box": 1}}]}"#, "box", "crate"), Ok(None));
        assert!(renamed_machine_key("{not json", "box", "crate").is_err());
    }

    #[test]
    fn machine_argv_and_link_times_parse_and_bad_ones_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), r#"{"machines": {"box": {"argv": ["ssh", "box"]}}, "link": {"silence_ms": 500, "backoff_ms": [100]}}"#);
        let config = load(dir.path(), &Config::default());
        assert_eq!(config.machines["box"].argv, Some(vec!["ssh".to_owned(), "box".to_owned()]));
        assert_eq!(
            (config.link.silence(), config.link.backoff(0), config.link.backoff(7), config.link.connect()),
            (Duration::from_millis(500), Duration::from_millis(100), Duration::from_millis(100), Duration::from_secs(5))
        );
        assert_eq!(error_file(dir.path()), None);

        for text in [r#"{"machines": {"a/b": {}}}"#, r#"{"machines": {"box": {"argv": []}}}"#, r#"{"link": {"read_ms": 0}}"#, r#"{"link": {"backoff_ms": []}}"#, r#"{"link": {"nope": 1}}"#] {
            write(dir.path(), text);
            assert_eq!(load(dir.path(), &Config::default()), Config::default(), "{text}");
            assert!(error_file(dir.path()).is_some(), "{text}");
        }
    }

    #[test]
    fn agent_workspaces_parse_and_bad_ones_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path(), &Config::default()).agent_workspaces, AgentWorkspacesConfig::default());

        write(dir.path(), r#"{"agent_workspaces": {"root": "~/ws", "external": {"gtm": {"command": "claude {{ .Dir }}"}}}}"#);
        let config = load(dir.path(), &Config::default());
        assert_eq!(config.agent_workspaces.root.as_deref(), Some("~/ws"));
        assert_eq!(config.agent_workspaces.external["gtm"].command.as_deref(), Some("claude {{ .Dir }}"));
        assert_eq!(error_file(dir.path()), None);

        for text in [
            r#"{"agent_workspaces": {"root": "relative/ws"}}"#,
            r#"{"agent_workspaces": {"nope": 1}}"#,
            r#"{"agent_workspaces": {"schedules": false}}"#,
            r#"{"agent_workspaces": {"external": {"gtm": {"nope": 1}}}}"#,
            r#"{"agent_workspaces": {"external": {" ": {}}}}"#,
            r#"{"agent_workspaces": {"external": {"gtm": {"command": "{{ range .X }}"}}}}"#,
        ] {
            write(dir.path(), text);
            assert_eq!(load(dir.path(), &config).agent_workspaces, config.agent_workspaces, "{text}");
            assert!(error_file(dir.path()).is_some(), "{text}");
        }
    }

    #[test]
    fn rules_and_agents_parse_and_bad_ones_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            r#"{"agents": {"default": "claude", "profiles": {"claude": {"command": "claude", "flags": ["--x"], "env": {"A": "b"}}}}, "rules": [{"pattern": "", "setup": ["hive drive init"]}, {"pattern": "grafana/*", "branch_template": "hay-kot/{slug}", "clone_strategy": "worktree", "terminals": [{"name": "dev", "command": "make dev"}]}]}"#,
        );
        let config = load(dir.path(), &Config::default());
        assert_eq!((config.rules.len(), config.agents.profiles["claude"].flags.clone(), config.agents.default.as_deref()), (2, vec!["--x".to_owned()], Some("claude")));
        assert_eq!(error_file(dir.path()), None);

        for text in [
            r#"{"rules": [{"setup": ["x"]}]}"#,
            r#"{"rules": [{"pattern": "", "nope": 1}]}"#,
            r#"{"rules": [{"pattern": "", "branch_template": "{bogus}"}]}"#,
            r#"{"rules": [{"pattern": "", "copy": ["../x"]}]}"#,
            r#"{"rules": [{"pattern": "", "clone_strategy": "sideways"}]}"#,
            r#"{"agents": {"profiles": {"x": {"command": ""}}}}"#,
            r#"{"agents": {"nope": 1}}"#,
        ] {
            write(dir.path(), text);
            assert_eq!(load(dir.path(), &config), config, "{text}");
            assert!(error_file(dir.path()).is_some(), "{text}");
        }
    }

    #[test]
    fn the_watcher_reports_errors_and_applies_the_next_good_file() {
        let dir = tempfile::tempdir().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let _watcher = watch(dir.path(), true, Config::default(), None, move |c, _| sink.lock().unwrap().push(c.log)).unwrap();

        write(dir.path(), "{ nope");
        wait_for("daemon.error", || error_file(dir.path()).is_some());

        write(dir.path(), r#"{"log": "debug"}"#);
        wait_for("daemon.error to go", || error_file(dir.path()).is_none());
        wait_for("on_change with debug", || seen.lock().unwrap().last().is_some_and(|l| l == "debug"));
    }

    #[test]
    fn an_edit_written_right_after_watch_returns_still_applies() {
        let dir = tempfile::tempdir().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let _watcher = watch(dir.path(), true, Config::default(), None, move |c, _| sink.lock().unwrap().push(c.log)).unwrap();
        write(dir.path(), r#"{"log": "debug"}"#);
        wait_for("on_change with debug", || seen.lock().unwrap().last().is_some_and(|l| l == "debug"));
    }

    #[test]
    fn a_stored_name_that_shows_nothing_counts_as_none_and_the_rest_of_the_file_applies() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("daemon.json"), "{\"user\": \"ada\", \"share\": {\"name\": \"\u{3164}\"}}").unwrap();
        let (config, error) = load_with_error(home.path(), &Config::default());
        assert_eq!((config.user.as_deref(), config.share.name.as_str(), error), (Some("ada"), "", None));
    }
}
