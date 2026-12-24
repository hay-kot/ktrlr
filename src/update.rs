//! The app's own updates. An installed app (Linux: `~/.local/share/ktrlr`,
//! macOS: `Ktrlr.app`) checks the latest GitHub release's `latest.json` a
//! little after it opens and every hour, downloads a newer build for this
//! machine, checks its sha256 and unpacks it next to itself (`<install>.new`).
//! The frame then shows "Restart"; the swap happens on restart or the next
//! quit, or before opening the next window after a crash. The first start
//! after a swap runs `hc update` for the core.
//!
//! A build from source never updates: only `scripts/package` (the release
//! builds) sets `KTRLR_APP_RELEASE`. `scripts/install-macos` makes a
//! Ktrlr.app too, so the install's shape alone can't tell.
//!
//! Updates come from a release channel (settings.json `updates.channel`, t-nularfv5): dev gets
//! every release, stable the ones Hayden promotes. The channel's manifest is
//! `<releases>/download/channels/<channel>.json`, written by `scripts/channel-publish`. An
//! install never moves to an older version, so a switch from dev to stable waits for stable to
//! pass the running build.
//!
//! The core follows the app: each app release pins one herdr-core
//! (`distribution/core-pin`), and the first start after an app update brings
//! the core to that pin. Herdr's own core feed is never read.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::settings::UpdateChannel;

const EVERY: Duration = Duration::from_secs(60 * 60);
/// After a failed check or download (offline, a damaged file).
const RETRY: Duration = Duration::from_secs(30 * 60);

/// Where this app is installed: the folder (Linux) or bundle (macOS) an
/// update replaces. Read once: after a swap this process's own file is gone.
fn root() -> Option<PathBuf> {
    static ROOT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    ROOT.get_or_init(find_root).clone()
}

fn find_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let dir = exe.parent()?;
    if cfg!(target_os = "macos") {
        // Ktrlr.app/Contents/MacOS/Ktrlr
        let bundle = dir.parent()?.parent()?;
        (bundle.extension()? == "app").then(|| bundle.to_path_buf())
    } else {
        // The release folder holds the binary and its icon; cargo's target/ doesn't.
        dir.join("ktrlr.svg").is_file().then(|| dir.to_path_buf())
    }
}

/// The folder or bundle name inside a release tarball.
const PACKED: &str = if cfg!(target_os = "macos") { "Ktrlr.app" } else { "ktrlr" };

fn beside(root: &Path, suffix: &str) -> PathBuf {
    let mut name = root.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    // macOS: Spotlight skips a folder ending in `.noindex`, so a staged
    // `Ktrlr.app.new` never shows up in search under that name.
    if cfg!(target_os = "macos") {
        name.push(".noindex");
    }
    root.with_file_name(name)
}

fn target() -> String {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    };
    format!("{os}-{}", std::env::consts::ARCH)
}

/// Laid out like GitHub Releases: `<base>/latest/download/<file>` for the
/// newest release, `<base>/download/v<version>/<file>` for one release.
fn releases() -> String {
    std::env::var("KTRLR_RELEASES_URL").unwrap_or_else(|_| "https://github.com/hay-kot/ktrlr/releases".into())
}

fn latest_url(releases: &str) -> String {
    format!("{releases}/latest/download/latest.json")
}

fn channel_url(releases: &str, channel: UpdateChannel) -> String {
    format!("{releases}/download/channels/{}.json", channel.as_str())
}

fn asset_url(releases: &str, version: &str, file: &str) -> String {
    format!("{releases}/download/v{version}/{file}")
}

/// A stable's merged notes, which `mise run promote` uploads beside the channel manifests.
fn stable_notes_url(releases: &str, version: &str) -> String {
    format!("{releases}/download/channels/stable-{version}.md")
}

/// What the last check found on its channel: the channel's version, or `missing` when the channel
/// has no release yet (no stable before the first promotion).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct ChannelInfo {
    pub name: &'static str,
    pub version: Option<String>,
    pub missing: bool,
    /// Problems known in the channel's version (stable.json `known_issues`, `mise run promote --known`).
    pub known_issues: Vec<KnownIssue>,
    /// Versions pulled from the channel, with why (stable.json `withdrawn`, `mise run promote --withdraw`).
    pub withdrawn: Vec<Withdrawn>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct KnownIssue {
    pub task: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Withdrawn {
    pub version: String,
    pub reason: String,
}

static CHANNEL: Mutex<Option<ChannelInfo>> = Mutex::new(None);

/// The channel settings.json names. Read from the file at each check, on the checker's thread:
/// the app's settings live on the UI thread, and a check an hour apart (or right after a switch,
/// which runs `app.check_updates`) needs no faster path to follow an edit.
pub(crate) fn channel() -> UpdateChannel {
    let channel = crate::settings::load_person().ok().and_then(|person| person.updates.channel).unwrap_or_default();
    *PICKED.lock().unwrap() = Some(channel);
    channel
}

static PICKED: Mutex<Option<UpdateChannel>> = Mutex::new(None);

/// The channel an installed release updates from, for its daemon's hello: the daemon then belongs to this app, and a
/// hub never installs ktrl over it. None from a build from source, which updates with git.
pub(crate) fn app_channel() -> Option<UpdateChannel> {
    checks_app().map(|_| channel())
}

/// The channel as the last read of settings.json found it, for callers that run often (the
/// Updates status every frame): the file once, then each check's read.
pub(crate) fn picked_channel() -> UpdateChannel {
    let picked = *PICKED.lock().unwrap();
    picked.unwrap_or_else(channel)
}

/// The first start of an installed release that has channels writes one: dev for an install an
/// earlier build already ran in (it was on the train every release rode), stable for a new one.
pub fn settle_channel() {
    if checks_app().is_none() {
        return;
    }
    let Ok(person) = crate::settings::load_person() else { return };
    if person.updates.channel.is_some() {
        return;
    }
    let channel = initial_channel(crate::mods::app_dir().join("update-notes.json").exists());
    match crate::settings::write_update_channel(channel) {
        Ok(()) => tracing::info!("update channel: {}", channel.as_str()),
        Err(e) => tracing::warn!("update channel: {e}"),
    }
}

fn initial_channel(ran_before: bool) -> UpdateChannel {
    if ran_before { UpdateChannel::Dev } else { UpdateChannel::Stable }
}

/// The version downloaded and waiting for a restart.
static READY: Mutex<Option<String>> = Mutex::new(None);

pub fn ready() -> Option<String> {
    READY.lock().unwrap().clone()
}

/// The core the app runs, from its `server.status`, and a newer release waiting.
#[derive(Clone, Default, serde::Serialize)]
pub struct CoreInfo {
    pub version: Option<String>,
    /// A package manager that owns it (homebrew, nix, mise): never updated by the app.
    pub managed: Option<String>,
    pub ready: Option<String>,
    pub updating: bool,
    pub error: Option<String>,
}

static CORE: Mutex<CoreInfo> = Mutex::new(CoreInfo { version: None, managed: None, ready: None, updating: false, error: None });
/// When the last check succeeded (unix seconds); a failed check clears it.
static CHECKED: Mutex<Option<u64>> = Mutex::new(None);
/// "Check now" wakes the checker early.
static WAKE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
/// The checker runs (a release, or pointed at a test server), and is looking right now.
static RUNNING: AtomicBool = AtomicBool::new(false);
static CHECKING: AtomicBool = AtomicBool::new(false);

pub fn core() -> CoreInfo {
    CORE.lock().unwrap().clone()
}

/// What the connected core says about itself (on connect and every reconnect).
pub fn set_core(version: Option<String>, managed: Option<String>) {
    let mut c = CORE.lock().unwrap();
    if let (Some(have), Some(ready)) = (&version, &c.ready)
        && !newer(ready, have)
    {
        c.ready = None;
    }
    c.version = version;
    c.managed = managed;
    if c.managed.is_some() {
        c.error = None;
    }
}

/// A release build checks; a source build only when pointed at a test release server.
pub(crate) fn checks_app() -> Option<PathBuf> {
    root().filter(|_| option_env!("KTRLR_APP_RELEASE").is_some() || std::env::var_os("KTRLR_RELEASES_URL").is_some())
}

/// For the settings screen: both programs, what's waiting, when we last looked.
pub fn status() -> serde_json::Value {
    serde_json::json!({
        "app": { "version": env!("CARGO_PKG_VERSION"), "ready": ready(), "updates": checks_app().is_some(), "path": std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default() },
        "notes": crate::update_notes::notes(ready().as_deref()),
        "core": core(),
        "daemon": crate::daemon::status(),
        "channel": CHANNEL.lock().unwrap().clone(),
        "checked": *CHECKED.lock().unwrap(),
        "checks": RUNNING.load(Ordering::Relaxed),
        "checking": CHECKING.load(Ordering::Relaxed),
        "daily_count": crate::daily_count::status(),
    })
}

pub fn check_now() {
    if RUNNING.load(Ordering::Relaxed) {
        CHECKING.store(true, Ordering::Relaxed);
    }
    *WAKE.0.lock().unwrap() = true;
    WAKE.1.notify_all();
}

fn sleep(d: Duration) {
    let woken = WAKE.0.lock().unwrap();
    let (mut woken, _) = WAKE.1.wait_timeout_while(woken, d, |w| !*w).unwrap();
    *woken = false;
}

/// Starts checking in the background if this is an installed release.
pub fn start() {
    let Some(root) = checks_app() else {
        tracing::info!("a build from source: no updates");
        return;
    };
    RUNNING.store(true, Ordering::Relaxed);
    CHECKING.store(true, Ordering::Relaxed);
    std::thread::spawn(move || {
        sleep(Duration::from_secs(10));
        loop {
            CHECKING.store(true, Ordering::Relaxed);
            let mut wait = EVERY;
            let mut succeeded = true;
            match check(&root) {
                Ok(found) => {
                    if found.is_some() {
                        *READY.lock().unwrap() = found;
                    }
                }
                Err(e) => {
                    tracing::warn!("update check: {e}");
                    wait = RETRY;
                    succeeded = false;
                }
            }
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            *CHECKED.lock().unwrap() = checked_at(succeeded, now);
            CHECKING.store(false, Ordering::Relaxed);
            sleep(wait);
        }
    });
}

fn checked_at(succeeded: bool, now: u64) -> Option<u64> {
    succeeded.then_some(now)
}

/// `hc update` (terminals keep running; the app reconnects when the core restarts).
pub fn update_core() {
    {
        let mut c = CORE.lock().unwrap();
        if c.updating || c.managed.is_some() {
            return;
        }
        c.updating = true;
        c.error = None;
    }
    std::thread::spawn(|| {
        let result = crate::core_bin::update();
        let mut c = CORE.lock().unwrap();
        c.updating = false;
        match result {
            Ok(now) => {
                c.version = Some(now.trim_start_matches("hc ").to_owned());
                c.ready = None;
            }
            Err(e) => {
                c.error = Some(e);
            }
        }
    });
}

/// Downloads the latest release if it's newer. Ok(Some): a version is ready.
fn check(root: &Path) -> Result<Option<String>, String> {
    check_from(root, &releases(), channel())
}

/// The channel's manifest, or None when the channel has no release yet. Dev falls back to the
/// newest release's latest.json, which is what dev is; stable never does.
fn channel_manifest(releases: &str, channel: UpdateChannel) -> Result<Option<String>, String> {
    if let Some(text) = curl_found(&channel_url(releases, channel))? {
        return Ok(Some(text));
    }
    match channel {
        UpdateChannel::Dev => curl_text(&latest_url(releases)).map(Some),
        UpdateChannel::Stable => Ok(None),
    }
}

/// What the channel offers: its manifest, and what the Updates page says about the channel.
fn read_channel(releases: &str, channel: UpdateChannel) -> Result<(ChannelInfo, Option<serde_json::Value>), String> {
    let path = format!("{}.json", channel.as_str());
    let Some(text) = channel_manifest(releases, channel)? else {
        return Ok((ChannelInfo { name: channel.as_str(), missing: true, ..ChannelInfo::default() }, None));
    };
    let manifest: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
    let version = manifest["version"].as_str().ok_or(format!("{path}: no version"))?.to_owned();
    // A list the app cannot read is left out, never a failed check: the update itself still works.
    fn list<T: serde::de::DeserializeOwned>(manifest: &serde_json::Value, key: &str) -> Vec<T> {
        manifest.get(key).cloned().and_then(|value| serde_json::from_value(value).ok()).unwrap_or_default()
    }
    let info = ChannelInfo { name: channel.as_str(), version: Some(version), missing: false, known_issues: list(&manifest, "known_issues"), withdrawn: list(&manifest, "withdrawn") };
    Ok((info, Some(manifest)))
}

fn check_from(root: &Path, releases: &str, channel: UpdateChannel) -> Result<Option<String>, String> {
    let (info, manifest) = read_channel(releases, channel)?;
    *CHANNEL.lock().unwrap() = Some(info.clone());
    let (Some(manifest), Some(version)) = (manifest, info.version) else {
        return Ok(None);
    };
    let version = version.as_str();
    // Before the version check: a new stable install runs the channel's version and wants its notes too. Without them the
    // Updates page shows the dev releases one by one.
    if channel == UpdateChannel::Stable
        && !crate::update_notes::has_stable(version)
        && let Ok(Some(text)) = curl_found(&stable_notes_url(releases, version))
    {
        crate::update_notes::cache_stable(&text);
    }
    // Never an older version: a switch to a channel behind this build waits for it.
    if !newer(version, env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    // Notes are optional: a missing feed must never hold up the update.
    if !crate::update_notes::has(version)
        && let Ok(text) = curl_text(&asset_url(releases, version, "changelog.md"))
    {
        crate::update_notes::cache(&text);
    }
    let staged = beside(root, ".new");
    if staged_version(root).as_deref() == Some(version) {
        return Ok(Some(version.to_owned()));
    }
    let entry = &manifest["targets"][target()];
    let (Some(url), Some(sha)) = (entry["url"].as_str(), entry["sha256"].as_str()) else {
        return Ok(None);
    };
    tracing::info!("downloading Ktrlr {version}");
    let work = beside(root, ".download");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let result = unpack(url, sha, &work).and_then(|unpacked| {
        if version_of(&unpacked).as_deref() != Some(version) {
            return Err(format!("the download doesn't run as {version}"));
        }
        let _ = std::fs::remove_file(beside(root, ".new.json"));
        let _ = std::fs::remove_dir_all(&staged);
        std::fs::rename(&unpacked, &staged).map_err(|e| format!("{}: {e}", staged.display()))?;
        // Outside the bundle: writing a receipt must not change its signature.
        std::fs::write(beside(root, ".new.json"), serde_json::json!({ "version": version }).to_string()).map_err(|e| e.to_string())
    });
    let _ = std::fs::remove_dir_all(&work);
    result.map(|()| Some(version.to_owned()))
}

/// Downloads, checks and unpacks a release into `work`; returns the app inside.
fn unpack(url: &str, sha: &str, work: &Path) -> Result<PathBuf, String> {
    let tarball = work.join("app.tar.gz");
    run(crate::spawn::command(system("curl")).args(HTTPS_REDIRECTS).args(["-fsSL", "--max-time", "600", "-o"]).arg(&tarball).arg(url))?;
    let bytes = std::fs::read(&tarball).map_err(|e| e.to_string())?;
    if sha256(&bytes) != sha.to_ascii_lowercase() {
        return Err("the download is damaged (checksum mismatch)".into());
    }
    run(crate::spawn::command(system("tar")).arg("-xzf").arg(&tarball).arg("-C").arg(work))?;
    let app = work.join(PACKED);
    if cfg!(target_os = "macos") {
        // Authority is absent at -dv, even for a Developer ID release.
        let signature = crate::spawn::output(Command::new("/usr/bin/codesign").arg("-dvv").arg(&app).stdin(std::process::Stdio::null())).map_err(|e| format!("codesign: {e}"))?;
        prepare_macos_bundle(&app, &signature)?;
    }
    Ok(app)
}

fn prepare_macos_bundle(app: &Path, signature: &std::process::Output) -> Result<(), String> {
    if release_signature(signature.status.success(), &String::from_utf8_lossy(&signature.stderr))? {
        run(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(app))?;
    } else {
        // Only known dev builds may change the plist and lose their signature.
        let home = std::env::var("HOME").unwrap_or_default();
        let path = format!("{home}/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin");
        let plist = app.join("Contents/Info.plist");
        run(Command::new("/usr/libexec/PlistBuddy").arg("-c").arg(format!("Add :LSEnvironment:PATH string {path}")).arg(&plist))?;
        run(Command::new("/usr/bin/codesign").args(["--force", "--sign", "-"]).arg(app))?;
    }
    Ok(())
}

fn release_signature(success: bool, signature: &str) -> Result<bool, String> {
    if success && signature.lines().any(|line| line.starts_with("Authority=Developer ID Application:")) {
        Ok(true)
    } else if (success && signature.lines().any(|line| line == "Signature=adhoc")) || (!success && signature.lines().any(|line| line.ends_with(": code object is not signed at all"))) {
        Ok(false)
    } else {
        Err(format!("cannot determine app signature: {}", signature.trim()))
    }
}

/// curl and tar: on Windows its own (System32), since Git's tar, often first
/// on PATH, takes `C:\...` for a remote host.
pub fn system(name: &str) -> PathBuf {
    match std::env::var_os("SystemRoot").filter(|_| cfg!(windows)) {
        Some(root) => PathBuf::from(root).join("System32").join(format!("{name}.exe")),
        None => PathBuf::from(name),
    }
}

/// For every curl that follows redirects: a server may send it on, but never to plain http.
pub(crate) const HTTPS_REDIRECTS: [&str; 2] = ["--proto-redir", "=https"];

pub(crate) fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn curl_text(url: &str) -> Result<String, String> {
    let out = crate::spawn::output(crate::spawn::command(system("curl")).args(HTTPS_REDIRECTS).args(["-fsSL", "--max-time", "30", url]).stdin(Stdio::null())).map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(format!("{url}: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

/// Like `curl_text`, but a 404 is Ok(None): the file does not exist (yet), which is not a failure.
fn curl_found(url: &str) -> Result<Option<String>, String> {
    let out = crate::spawn::output(crate::spawn::command(system("curl")).args(HTTPS_REDIRECTS).args(["-sSL", "--max-time", "30", "-w", "\n%{http_code}", url]).stdin(Stdio::null()))
        .map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(format!("{url}: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let text = String::from_utf8(out.stdout).map_err(|e| e.to_string())?;
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", text.as_str()));
    match code.trim() {
        "200" => Ok(Some(body.to_owned())),
        "404" => Ok(None),
        code => Err(format!("{url}: HTTP {code}")),
    }
}

pub(crate) fn run(cmd: &mut Command) -> Result<(), String> {
    let out = crate::spawn::output(cmd.stdin(Stdio::null())).map_err(|e| format!("{:?}: {e}", cmd.get_program()))?;
    if out.status.success() { Ok(()) } else { Err(format!("{:?}: {}", cmd.get_program(), String::from_utf8_lossy(&out.stderr).trim())) }
}

fn exe_in(app: &Path) -> PathBuf {
    if cfg!(target_os = "macos") { app.join("Contents/MacOS/Ktrlr") } else { app.join(format!("ktrlr{}", std::env::consts::EXE_SUFFIX)) }
}

/// What `ktrlr --version` says in this folder or bundle (`0.2.0`).
fn version_of(app: &Path) -> Option<String> {
    let out = crate::spawn::output(crate::spawn::command(exe_in(app)).arg("--version").stdin(Stdio::null()).stderr(Stdio::null())).ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        return None;
    }
    text.trim().strip_prefix("ktrlr ").map(str::to_owned)
}

/// `a` is a later version than `b` (semver; `0.2.0-rc.1` comes before `0.2.0`).
pub(crate) fn newer(a: &str, b: &str) -> bool {
    fn parts(v: &str) -> (Vec<u64>, Option<&str>) {
        let (core, pre) = v.trim_start_matches('v').split_once('-').map_or((v.trim_start_matches('v'), None), |(c, p)| (c, Some(p)));
        (core.split('.').map(|n| n.parse().unwrap_or(0)).collect(), pre)
    }
    let ((ca, pa), (cb, pb)) = (parts(a), parts(b));
    match ca.cmp(&cb) {
        std::cmp::Ordering::Equal => match (pa, pb) {
            (None, Some(_)) => true,
            (Some(x), Some(y)) => x > y,
            _ => false,
        },
        o => o == std::cmp::Ordering::Greater,
    }
}

/// A receipt is published only after the archive and its executable were verified.
/// Legacy stages without one are left for the normal checker to download again.
fn staged_version(root: &Path) -> Option<String> {
    let staged = beside(root, ".new");
    let receipt = beside(root, ".new.json");
    let version = std::fs::read(&receipt).ok().and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok()).and_then(|value| value["version"].as_str().map(str::to_owned));
    let version = version?;
    if version_of(&staged).as_deref() != Some(&version) {
        tracing::warn!("update: staged executable does not match its verified manifest; discarding it");
        let _ = std::fs::remove_file(receipt);
        let _ = std::fs::remove_dir_all(staged);
        return None;
    }
    Some(version)
}

fn startup_target<'a>(running: &str, staged: Option<&'a str>, relaunched: Option<&str>) -> Option<&'a str> {
    if relaunched.is_some() {
        return None;
    }
    staged.filter(|version| newer(version, running))
}

/// Windows can't rename a folder that is a process's working directory, and a
/// launcher or shortcut may start the app in its own folder. Leave it before
/// the core and terminals inherit it, or no update could ever be put in place.
pub fn leave_install_folder() {
    if !cfg!(windows) {
        return;
    }
    let (Some(root), Ok(cwd)) = (root(), std::env::current_dir()) else { return };
    if cwd.canonicalize().is_ok_and(|cwd| cwd.starts_with(&root))
        && let Some(home) = std::env::home_dir()
        && let Err(e) = std::env::set_current_dir(&home)
    {
        tracing::warn!("update: cannot leave the install folder for {}: {e}", home.display());
    }
}

/// Recover a staged hotfix even when the previous window never quit cleanly.
/// The inherited expected version allows only one automatic relaunch.
pub fn apply_on_startup() -> bool {
    let expected = std::env::var("KTRLR_APP_UPDATE_EXPECTED").ok();
    if let Some(expected) = &expected {
        // SAFETY: startup runs before any app threads. Do not leak the guard
        // into the core's environment and every terminal it later starts.
        unsafe { std::env::remove_var("KTRLR_APP_UPDATE_EXPECTED") };
        if expected != env!("CARGO_PKG_VERSION") {
            tracing::warn!("update: relaunched as {}, expected {expected}; not retrying", env!("CARGO_PKG_VERSION"));
        }
        return false;
    }
    let Some(root) = checks_app() else { return false };
    let staged = staged_version(&root);
    let Some(version) = startup_target(env!("CARGO_PKG_VERSION"), staged.as_deref(), expected.as_deref()) else { return false };
    if swap(&root).is_err() {
        return false;
    }
    relaunch_expected(Some(version))
}

/// Puts the downloaded version in place of this one. The running app keeps
/// its files open, so it can go on until it quits. Ok(false) means nothing is ready.
/// Windows lets a running program's folder be renamed, not deleted: the old
/// one goes on the next start (`after_update`).
pub fn apply() -> std::io::Result<bool> {
    // A quit puts a ready update in place too, and can come while the window's own call still runs.
    static APPLYING: Mutex<()> = Mutex::new(());
    let _one = APPLYING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(root) = root() else { return Ok(false) };
    let staged = staged_version(&root);
    if ready().as_deref() != staged.as_deref() || !staged.as_deref().is_some_and(|version| newer(version, env!("CARGO_PKG_VERSION"))) {
        return Ok(false);
    }
    swap(&root).map(|()| true)
}

/// Names only a daemon's data home or a core install holds, never an app folder or bundle.
const NOT_APP_FILES: &[&str] = &["machine_id", "core", "bin", "run", "drive", "repos"];

/// Refuses a folder that holds daemon data or a core: the updater replaces and deletes whole
/// folders, and an app installed in the data home once took every database with it (t-erw08upb).
fn only_app(dir: &Path) -> std::io::Result<()> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Ok(()) };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if NOT_APP_FILES.contains(&name.as_str()) || name.ends_with(".db") {
            return Err(std::io::Error::other(format!("{} holds {name}: it is not only the app, so the update leaves it alone", dir.display())));
        }
    }
    Ok(())
}

fn remove_old(old: &Path) -> std::io::Result<()> {
    only_app(old)?;
    match std::fs::remove_dir_all(old) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn swap(root: &Path) -> std::io::Result<()> {
    let staged = beside(root, ".new");
    let old = beside(root, ".old");
    if let Err(e) = only_app(root).and_then(|()| only_app(&old)) {
        tracing::warn!("update: {e}");
        return Err(e);
    }
    let _ = remove_old(&old);
    if let Err(e) = std::fs::rename(root, &old) {
        tracing::warn!("update: cannot move {} aside: {e}", root.display());
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&staged, root) {
        tracing::warn!("update: cannot put the new version in place: {e}");
        if let Err(rollback) = std::fs::rename(&old, root) {
            tracing::error!("update: cannot restore the previous version: {rollback}");
        }
        return Err(e);
    }
    let _ = std::fs::remove_file(beside(root, ".new.json"));
    *READY.lock().unwrap() = None;
    let _ = std::fs::write(marker(), "");
    Ok(())
}

/// Opens the app again once this process has exited (after `apply`).
pub fn relaunch() -> bool {
    relaunch_expected(None)
}

fn relaunch_exe(root: Option<PathBuf>, expected: Option<&str>) -> Option<PathBuf> {
    match (root, expected) {
        (Some(root), _) => Some(exe_in(&root)),
        (None, None) => std::env::current_exe().ok(),
        (None, Some(_)) => None,
    }
}

#[cfg(windows)]
fn relaunch_expected(expected: Option<&str>) -> bool {
    let Some(exe) = relaunch_exe(root(), expected) else { return false };
    let exe = exe.to_string_lossy().replace('\'', "''");
    let script = format!("Wait-Process -Id {} -ErrorAction SilentlyContinue; Start-Process '{exe}'", std::process::id());
    let mut command = crate::spawn::command("powershell");
    if let Some(expected) = expected {
        command.env("KTRLR_APP_UPDATE_EXPECTED", expected);
    }
    let spawned = crate::spawn::spawn(command.args(["-NoProfile", "-NonInteractive", "-Command", &script]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()));
    match spawned {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!("update: cannot reopen the app: {e}");
            false
        }
    }
}

/// Opens the app again once this process has exited (after `apply`).
#[cfg(unix)]
fn relaunch_expected(expected: Option<&str>) -> bool {
    let root = root();
    let bundle = cfg!(target_os = "macos") && expected.is_none() && root.is_some();
    let target = if bundle { root } else { relaunch_exe(root, expected) };
    let Some(target) = target else { return false };
    let open = if bundle { r#"open "$1""# } else { r#"exec "$1""# };
    let script = format!("while kill -0 \"$0\" 2>/dev/null; do sleep 0.1; done; {open}");
    let spawned = {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("sh");
        if let Some(expected) = expected {
            command.env("KTRLR_APP_UPDATE_EXPECTED", expected);
        }
        crate::spawn::spawn(command.arg("-c").arg(script).arg(std::process::id().to_string()).arg(target).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0))
    };
    match spawned {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!("update: cannot reopen the app: {e}");
            false
        }
    }
}

/// Left by `apply`: the next start brings the core up to date too.
fn marker() -> PathBuf {
    crate::mods::app_dir().join(".updated")
}

/// The first start after an app update brings the core to the pinned release
/// (terminals kept). A core a package manager owns is left alone.
pub fn after_update(connected: std::sync::Arc<core_client::Core>) {
    if std::fs::remove_file(marker()).is_err() {
        return;
    }
    std::thread::spawn(move || {
        let status = connected.call("server.status", serde_json::json!({})).map_err(|e| e.to_string());
        let on_pin = runs_pinned(&status, crate::core_bin::pinned_version());
        if after_update_managed(status) {
            return;
        }
        // A restart drops every pane's connection for a second or more and replays every screen (t-fou947d9). With
        // the core already on the pin it changes nothing, so only a new pin restarts it (Hayden).
        if on_pin {
            tracing::info!("herdr-core already runs the pinned {}", crate::core_bin::pinned_version());
            remove_previous_app();
            return;
        }
        CORE.lock().unwrap().updating = true;
        let result = crate::core_bin::update();
        let mut core = CORE.lock().unwrap();
        core.updating = false;
        match result {
            Ok(now) => {
                remove_previous_app();
                tracing::info!("herdr-core is {now}");
                core.version = Some(now.trim_start_matches("hc ").to_owned());
                core.error = None;
            }
            Err(e) => {
                tracing::warn!("herdr-core update: {e}");
                core.error = Some(e);
            }
        }
    });
}

fn remove_previous_app() {
    if let Some(root) = root()
        && let Err(e) = remove_old(&beside(&root, ".old"))
    {
        tracing::warn!("update: {e}");
    }
}

/// Whether the core that answered `server.status` is the pinned release.
fn runs_pinned(status: &Result<serde_json::Value, String>, pinned: &str) -> bool {
    status.as_ref().ok().and_then(|s| s["version"].as_str()).is_some_and(|v| v.trim_start_matches("hc ") == pinned)
}

fn after_update_managed(status: Result<serde_json::Value, String>) -> bool {
    match status {
        Ok(status) => {
            let text = |key: &str| status[key].as_str().map(str::to_owned);
            set_core(text("version").map(|v| v.trim_start_matches("hc ").to_owned()), text("installed_by"));
            core().managed.is_some()
        }
        Err(e) => {
            tracing::warn!("cannot check core ownership after app update: {e}; attempting the core update");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_restart_reopens_source_build_but_update_requires_installation() {
        assert_eq!(relaunch_exe(None, None), std::env::current_exe().ok());
        assert_eq!(relaunch_exe(None, Some("1.0")), None);
        let root = PathBuf::from("install");
        assert_eq!(relaunch_exe(Some(root.clone()), None), Some(exe_in(&root)));
    }

    #[test]
    fn only_a_core_off_the_pin_is_restarted_after_an_app_update() {
        let status = |version: &str| Ok(serde_json::json!({ "version": version }));
        assert!(runs_pinned(&status("0.1.23"), "0.1.23"));
        assert!(runs_pinned(&status("hc 0.1.23"), "0.1.23"));
        assert!(!runs_pinned(&status("0.1.22"), "0.1.23"), "an older core moves to the pin");
        assert!(!runs_pinned(&status("0.1.24"), "0.1.23"), "a core off the pin moves to it");
        assert!(!runs_pinned(&Ok(serde_json::json!({})), "0.1.23"));
        assert!(!runs_pinned(&Err("connection closed".into()), "0.1.23"), "an unknown version still updates");
    }

    #[cfg(unix)]
    #[test]
    fn managed_cores_report_new_releases_without_running_updates() {
        // use_core changes PATH: run in a child process.
        const CHILD: &str = "KTRLR_TEST_MANAGED_CORE_UPDATE";
        if std::env::var_os(CHILD).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "update::tests::managed_cores_report_new_releases_without_running_updates", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            return;
        }
        crate::core_bin::use_core(PathBuf::from("/nonexistent/herdr-core"));
        for manager in ["nix", "homebrew", "mise", "system package manager"] {
            CORE.lock().unwrap().error = Some("an earlier update failed".into());
            set_core(Some("0.1.18".into()), Some(manager.into()));
            CORE.lock().unwrap().ready = Some("0.1.20".into());
            update_core();
            let state = core();
            assert_eq!(state.managed.as_deref(), Some(manager));
            assert!(!state.updating);
            assert!(state.error.is_none());
            assert_eq!(state.ready.as_deref(), Some("0.1.20"));
            assert!(after_update_managed(Ok(serde_json::json!({"version":"0.1.18", "installed_by":manager}))));
            assert!(!after_update_managed(Err("connection closed".into())), "a failed ownership lookup must still attempt the update");
        }
        assert!(!after_update_managed(Ok(serde_json::json!({"version":"0.1.18", "installed_by":null}))));
    }

    #[test]
    fn failed_check_clears_success_and_recovery_records_a_new_time() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        // An isolated release server drops the first connection, then recovers.
        // No environment changes, app window, core, or installed files are involved.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for recover in [false, true] {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                assert!(request.starts_with(b"GET /download/channels/stable.json HTTP/1.1\r\n"));
                if recover {
                    let body = format!(r#"{{"version":"{}"}}"#, env!("CARGO_PKG_VERSION"));
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                }
            }
        });
        let home = std::env::temp_dir().join(format!("ktrlr-offline-check-{}", std::process::id()));
        let mut checked = checked_at(true, 100);
        assert_eq!(checked, Some(100));
        let failed = check_from(&home, &url, UpdateChannel::Stable);
        assert!(failed.is_err(), "a dropped connection must fail: {failed:?}");
        checked = checked_at(failed.is_ok(), 200);
        assert_eq!(checked, None);
        let recovered = check_from(&home, &url, UpdateChannel::Stable);
        assert_eq!(recovered, Ok(None));
        checked = checked_at(recovered.is_ok(), 300);
        assert_eq!(checked, Some(300));
        server.join().unwrap();
    }

    /// A release server on localhost that answers `requests` requests from `routes` (path, status,
    /// body; anything else is a 404; a 302 leads to its body) and returns the paths it was asked for.
    fn serve(routes: Vec<(&'static str, u16, String)>, requests: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for _ in 0..requests {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let path = String::from_utf8_lossy(&request).split(' ').nth(1).unwrap_or_default().to_owned();
                let (status, body) = routes.iter().find(|(p, ..)| *p == path).map_or((404, String::new()), |(_, status, body)| (*status, body.clone()));
                let location = if status == 302 { format!("Location: {body}\r\n") } else { String::new() };
                write!(stream, "HTTP/1.1 {status} X\r\n{location}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                asked.push(path);
            }
            asked
        });
        (url, server)
    }

    #[test]
    fn a_download_follows_no_redirect_to_plain_http() {
        let (url, server) = serve(vec![("/a", 302, "http://127.0.0.1:9/b".into())], 3);
        let work = std::env::temp_dir();
        let errors = [curl_text(&format!("{url}/a")).unwrap_err(), curl_found(&format!("{url}/a")).unwrap_err(), unpack(&format!("{url}/a"), "00", &work).unwrap_err()];
        for error in errors {
            assert!(error.to_lowercase().contains("protocol"), "curl tried the address: {error}");
        }
        assert_eq!(server.join().unwrap(), ["/a", "/a", "/a"]);
    }

    #[test]
    fn each_channel_reads_its_own_manifest() {
        let body = |v: &str| format!(r#"{{"version":"{v}","targets":{{}},"channel":"x"}}"#);
        let (url, server) = serve(vec![("/download/channels/stable.json", 200, body("0.1.210")), ("/download/channels/dev.json", 200, body("0.1.214"))], 2);
        let (stable, _) = read_channel(&url, UpdateChannel::Stable).unwrap();
        let (dev, _) = read_channel(&url, UpdateChannel::Dev).unwrap();
        assert_eq!(stable, ChannelInfo { name: "stable", version: Some("0.1.210".into()), ..ChannelInfo::default() });
        assert_eq!(dev, ChannelInfo { name: "dev", version: Some("0.1.214".into()), ..ChannelInfo::default() });
        assert_eq!(server.join().unwrap(), ["/download/channels/stable.json", "/download/channels/dev.json"]);
    }

    #[test]
    fn stable_with_no_release_yet_stays_put_and_never_falls_back_to_dev() {
        let (url, server) = serve(vec![("/latest/download/latest.json", 200, r#"{"version":"99.0.0"}"#.into())], 1);
        let home = std::env::temp_dir().join(format!("ktrlr-no-stable-{}", std::process::id()));
        assert_eq!(check_from(&home, &url, UpdateChannel::Stable), Ok(None));
        assert_eq!(server.join().unwrap(), ["/download/channels/stable.json"], "no request for dev's latest.json");
        let (url, server) = serve(vec![], 1);
        assert_eq!(read_channel(&url, UpdateChannel::Stable).unwrap().0, ChannelInfo { name: "stable", missing: true, ..ChannelInfo::default() });
        server.join().unwrap();
    }

    #[test]
    fn the_channel_names_its_known_issues_and_withdrawn_versions_and_ignores_a_list_it_cannot_read() {
        let manifest = r#"{"version":"0.1.209","targets":{},"known_issues":[{"task":"t-abc","title":"Drive search misses folders with a space."}],"withdrawn":[{"version":"0.1.210","reason":"Remote terminals drop.","at":"2026-12-10T10:00:00Z"}]}"#;
        let (url, server) =
            serve(vec![("/download/channels/stable.json", 200, manifest.into()), ("/download/channels/dev.json", 200, r#"{"version":"0.1.214","known_issues":"not a list"}"#.into())], 2);
        let (stable, _) = read_channel(&url, UpdateChannel::Stable).unwrap();
        assert_eq!(stable.known_issues, [KnownIssue { task: "t-abc".into(), title: "Drive search misses folders with a space.".into() }]);
        assert_eq!(stable.withdrawn, [Withdrawn { version: "0.1.210".into(), reason: "Remote terminals drop.".into() }]);
        let (dev, _) = read_channel(&url, UpdateChannel::Dev).unwrap();
        assert_eq!((dev.version.as_deref(), dev.known_issues.len()), (Some("0.1.214"), 0));
        server.join().unwrap();
    }

    #[test]
    fn dev_without_its_manifest_reads_the_newest_release() {
        let (url, server) = serve(vec![("/latest/download/latest.json", 200, r#"{"version":"0.1.214"}"#.into())], 2);
        let (dev, _) = read_channel(&url, UpdateChannel::Dev).unwrap();
        assert_eq!(dev.version.as_deref(), Some("0.1.214"));
        assert_eq!(server.join().unwrap(), ["/download/channels/dev.json", "/latest/download/latest.json"]);
    }

    #[test]
    fn a_channel_behind_this_build_downloads_nothing() {
        let behind = format!(r#"{{"version":"0.0.1","targets":{{"{}":{{"url":"http://127.0.0.1:9/never","sha256":"00"}}}}}}"#, target());
        let (url, server) = serve(vec![("/download/channels/stable.json", 200, behind)], 2);
        let home = std::env::temp_dir().join(format!("ktrlr-behind-{}", std::process::id()));
        assert_eq!(check_from(&home, &url, UpdateChannel::Stable), Ok(None));
        assert_eq!(
            server.join().unwrap(),
            ["/download/channels/stable.json", "/download/channels/stable-0.0.1.md"],
            "the stable's merged notes (missing here, which is no failure), but no changelog and no download for an older version"
        );
        assert!(!beside(&home, ".download").exists());
    }

    #[test]
    fn a_server_error_is_a_failed_check_not_a_missing_channel() {
        let (url, server) = serve(vec![("/download/channels/stable.json", 503, String::new())], 1);
        assert!(read_channel(&url, UpdateChannel::Stable).is_err());
        server.join().unwrap();
    }

    #[test]
    fn the_first_start_picks_dev_where_an_earlier_build_ran_and_stable_on_a_new_install() {
        assert_eq!(initial_channel(true), UpdateChannel::Dev);
        assert_eq!(initial_channel(false), UpdateChannel::Stable);
    }

    #[test]
    fn startup_applies_only_a_newer_version_and_never_relaunches_twice() {
        assert_eq!(startup_target("0.1.7", Some("0.1.8"), None), Some("0.1.8"));
        for staged in [None, Some("0.1.6"), Some("0.1.7")] {
            assert_eq!(startup_target("0.1.7", staged, None), None);
        }
        for expected in ["0.1.7", "0.1.8", "0.1.9"] {
            assert_eq!(startup_target("0.1.7", Some("0.1.8"), Some(expected)), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn stages_need_a_receipt_and_a_matching_executable() {
        use std::os::unix::fs::PermissionsExt;
        let work = std::env::temp_dir().join(format!("ktrlr-update-{}", std::process::id()));
        let root = work.join(PACKED);
        let staged = beside(&root, ".new");
        let receipt = beside(&root, ".new.json");
        let exe = exe_in(&staged);
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "#!/bin/sh\necho ktrlr 0.1.8\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(staged_version(&root), None);
        assert!(staged.is_dir()); // Legacy stages are left for the checker.
        std::fs::write(&receipt, r#"{"version":"0.1.8"}"#).unwrap();
        assert_eq!(staged_version(&root).as_deref(), Some("0.1.8"));
        std::fs::write(&receipt, r#"{"version":"0.1.9"}"#).unwrap();
        assert_eq!(staged_version(&root), None);
        assert!(!staged.exists());
        assert!(!receipt.exists());
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "corrupt").unwrap();
        std::fs::write(&receipt, r#"{"version":"0.1.8"}"#).unwrap();
        assert_eq!(staged_version(&root), None);
        assert!(!staged.exists());
        std::fs::remove_dir_all(work).unwrap();
    }

    // Windows' remove_dir_all deletes the file blocker, so the swap goes through there.
    #[cfg(unix)]
    #[test]
    fn failed_swap_keeps_the_download_and_reports_the_os_error() {
        let work = std::env::temp_dir().join(format!("ktrlr-update-blocked-{}", std::process::id()));
        let root = work.join(PACKED);
        let staged = beside(&root, ".new");
        let receipt = beside(&root, ".new.json");
        let old = beside(&root, ".old");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(&receipt, r#"{"version":"9.9.9"}"#).unwrap();
        // A file at the backup path blocks renaming the installed folder.
        std::fs::write(&old, "blocker").unwrap();
        let error = swap(&root).unwrap_err();
        assert!(error.raw_os_error().is_some(), "{error}");
        assert!(root.is_dir());
        assert!(staged.is_dir());
        assert!(receipt.is_file());
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "blocker");
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn failed_install_restores_the_previous_version() {
        let work = std::env::temp_dir().join(format!("ktrlr-update-rollback-{}", std::process::id()));
        let root = work.join(PACKED);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("previous"), "keep me").unwrap();
        // The missing stage fails only after the installed folder was moved.
        let error = swap(&root).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(std::fs::read_to_string(root.join("previous")).unwrap(), "keep me");
        assert!(!beside(&root, ".old").exists());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_folder_holding_daemon_data_or_a_core_is_never_swapped_or_deleted() {
        for kept in ["machine_id", "sessions.db", "core", "bin"] {
            let work = std::env::temp_dir().join(format!("ktrlr-update-data-{kept}-{}", std::process::id()));
            let root = work.join(PACKED);
            let staged = beside(&root, ".new");
            std::fs::create_dir_all(&root).unwrap();
            std::fs::create_dir_all(&staged).unwrap();
            std::fs::create_dir_all(root.join("app-file")).unwrap();
            if kept.ends_with(".db") || kept == "machine_id" {
                std::fs::write(root.join(kept), "data").unwrap();
            } else {
                std::fs::create_dir_all(root.join(kept)).unwrap();
            }
            let error = swap(&root).unwrap_err();
            assert!(error.to_string().contains(kept), "{error}");
            assert!(root.join(kept).exists() && root.join("app-file").exists(), "{kept}: the folder stays as it was");
            assert!(staged.is_dir(), "{kept}: the download stays for later");
            assert!(!beside(&root, ".old").exists());

            // An old folder that holds data is kept too, and blocks the swap.
            std::fs::remove_dir_all(&root).unwrap();
            std::fs::create_dir_all(&root).unwrap();
            let old = beside(&root, ".old");
            std::fs::create_dir_all(&old).unwrap();
            std::fs::write(old.join("machine_id"), "data").unwrap();
            assert!(swap(&root).is_err());
            assert!(remove_old(&old).is_err());
            assert!(old.join("machine_id").is_file(), "{kept}: data in .old is never deleted");
            std::fs::remove_dir_all(work).unwrap();
        }
    }

    #[test]
    fn an_app_only_folder_still_swaps_and_drops_the_old_one() {
        let work = std::env::temp_dir().join(format!("ktrlr-update-app-only-{}", std::process::id()));
        let root = work.join(PACKED);
        let staged = beside(&root, ".new");
        let old = beside(&root, ".old");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("version"), "old").unwrap();
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("version"), "new").unwrap();
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("version"), "older").unwrap();
        swap(&root).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("version")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(old.join("version")).unwrap(), "old");
        remove_old(&old).unwrap();
        assert!(!old.exists());
        remove_old(&old).unwrap();
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn signature_inspection_fails_closed() {
        let release = include_str!("../scripts/fixtures/codesign/developer-id.txt");
        let adhoc = include_str!("../scripts/fixtures/codesign/adhoc.txt");
        let unsigned = include_str!("../scripts/fixtures/codesign/unsigned.txt");
        assert_eq!(release_signature(true, release), Ok(true));
        assert_eq!(release_signature(true, adhoc), Ok(false));
        assert_eq!(release_signature(false, unsigned), Ok(false));
        for (success, output) in [(false, release), (false, adhoc), (true, unsigned), (true, ""), (false, "codesign: internal error"), (true, "Authority=Apple Development: Someone")] {
            assert!(release_signature(success, output).unwrap_err().starts_with("cannot determine app signature:"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn unknown_signature_does_not_modify_the_bundle() {
        use std::os::unix::process::ExitStatusExt;
        let work = std::env::temp_dir().join(format!("ktrlr-unknown-signature-{}", std::process::id()));
        let plist = work.join("Contents/Info.plist");
        std::fs::create_dir_all(plist.parent().unwrap()).unwrap();
        std::fs::write(&plist, "unchanged plist").unwrap();
        let signature = std::process::Output { status: std::process::ExitStatus::from_raw(1 << 8), stdout: Vec::new(), stderr: b"codesign: internal error".to_vec() };
        assert_eq!(prepare_macos_bundle(&work, &signature), Err("cannot determine app signature: codesign: internal error".into()));
        assert_eq!(std::fs::read_to_string(plist).unwrap(), "unchanged plist");
        assert_eq!(std::fs::read_dir(work.join("Contents")).unwrap().count(), 1);
        std::fs::remove_dir_all(work).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "downloads the current release; runs real codesign on isolated bundles"]
    fn macos_unpack_preserves_release_signature_and_prepares_dev_builds() {
        let version = env!("CARGO_PKG_VERSION");
        let manifest: serde_json::Value = serde_json::from_str(&curl_text(&asset_url(&releases(), version, "latest.json")).unwrap()).unwrap();
        let work = std::env::temp_dir().join(format!("ktrlr-signature-test-{}", std::process::id()));
        let signed = work.join("signed");
        let reference = work.join("reference");
        std::fs::create_dir_all(&signed).unwrap();
        std::fs::create_dir_all(&reference).unwrap();
        let entry = &manifest["targets"][target()];
        let app = unpack(entry["url"].as_str().unwrap(), entry["sha256"].as_str().unwrap(), &signed).unwrap();
        let signature = Command::new("/usr/bin/codesign").arg("-dvv").arg(&app).output().unwrap();
        assert_eq!(release_signature(signature.status.success(), &String::from_utf8_lossy(&signature.stderr)), Ok(true));
        run(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&app)).unwrap();
        run(Command::new("tar").arg("-xzf").arg(signed.join("app.tar.gz")).arg("-C").arg(&reference)).unwrap();
        for file in ["Contents/Info.plist", "Contents/MacOS/Ktrlr", "Contents/_CodeSignature/CodeResources"] {
            assert_eq!(std::fs::read(app.join(file)).unwrap(), std::fs::read(reference.join(PACKED).join(file)).unwrap(), "{file} was modified");
        }
        for kind in ["adhoc", "unsigned"] {
            let source = reference.join(PACKED);
            let mut codesign = Command::new("/usr/bin/codesign");
            if kind == "adhoc" {
                codesign.args(["--force", "--sign", "-"]);
            } else {
                codesign.arg("--remove-signature");
            }
            run(codesign.arg(&source)).unwrap();
            let archive = work.join(format!("{kind}.tar.gz"));
            run(Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(&reference).arg(PACKED)).unwrap();
            let dev = work.join(kind);
            std::fs::create_dir_all(&dev).unwrap();
            let sha = sha256(&std::fs::read(&archive).unwrap());
            let app = unpack(&format!("file://{}", archive.display()), &sha, &dev).unwrap();
            let signature = Command::new("/usr/bin/codesign").arg("-dvv").arg(&app).output().unwrap();
            assert!(signature.status.success());
            let signature = String::from_utf8_lossy(&signature.stderr);
            assert_eq!(release_signature(true, &signature), Ok(false));
            assert!(signature.lines().any(|line| line == "Signature=adhoc"));
            run(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&app)).unwrap();
            let path = Command::new("/usr/libexec/PlistBuddy").args(["-c", "Print :LSEnvironment:PATH"]).arg(app.join("Contents/Info.plist")).output().unwrap();
            assert!(path.status.success());
            assert!(String::from_utf8_lossy(&path.stdout).contains("/opt/homebrew/bin"));
        }
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn versions_compare_like_semver() {
        assert!(newer("0.2.0", "0.1.9"));
        assert!(newer("0.10.0", "0.9.0"));
        assert!(newer("1.0.0", "1.0.0-rc.1"));
        assert!(!newer("1.0.0-rc.1", "1.0.0"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.0.9", "0.1.0"));
    }

    #[test]
    fn sha256_is_hex() {
        assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
