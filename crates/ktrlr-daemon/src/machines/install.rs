//! Puts `ktrl` on a machine the way herdr-core puts `hc` there: probe
//! `uname -sm`, copy this build when the OS and CPU match, otherwise fetch
//! that platform's ktrl from this version's release. Every step goes through
//! core's own channel to the machine (`hc exec --on`), so a machine core
//! reaches with `--via` installs as one it reaches over ssh.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ktrlr_proto::{ErrorKind, RpcError};
use serde::Deserialize;

use super::catalog::{MachineCatalog, capture_command, hc_error, remote_ktrl};
use crate::session_token::sha256_hex;

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Core takes at most 8 MB of stdin per exec; a smaller piece keeps each call short on a slow link.
const PIECE: usize = 4 << 20;
const PROBE_SECS: u64 = 60;
const PIECE_SECS: u64 = 600;

/// Puts this daemon's `ktrl` on a machine.
pub trait Installer: Send + Sync {
    /// Makes `ktrl` of this version runnable at the path `default_argv` names on `machine`, core's name for it. Each line of progress goes to `log`.
    fn install(&self, machine: &str, log: &dyn Fn(&str)) -> Result<(), RpcError>;
    /// Removes the `ktrl-<version>` binaries on `machine` that are older than this version and that no process runs. Each removal goes to `log`.
    fn prune(&self, machine: &str, log: &dyn Fn(&str)) -> Result<(), RpcError>;
    /// The newest `ktrl-<version>` on `machine`, for a link when this version is not installed.
    fn newest_ktrl(&self, machine: &str) -> Result<Option<KtrlVersion>, RpcError>;
}

/// Where ktrl releases come from, laid out like GitHub Releases (`<base>/download/v<version>/<file>`).
pub trait ReleaseSource: Send + Sync {
    fn base(&self) -> String;
    /// The bytes at `url`, or why there are none.
    fn fetch(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// ktrlr's GitHub releases, the app updater's source (`KTRLR_RELEASES_URL` replaces it).
pub struct GithubReleases;

impl ReleaseSource for GithubReleases {
    fn base(&self) -> String {
        std::env::var("KTRLR_RELEASES_URL").unwrap_or_else(|_| "https://github.com/hay-kot/ktrlr/releases".into())
    }

    fn fetch(&self, url: &str) -> Result<Vec<u8>, String> {
        let mut curl = std::process::Command::new("curl");
        curl.args(["--proto-redir", "=https", "-fsSL", "--max-time", "300", url]);
        let output = capture_command(curl, None, Duration::from_secs(310)).map_err(|e| format!("curl {url}: {e}"))?;
        if output.code != 0 {
            return Err(format!("curl {url}: {}", String::from_utf8_lossy(&output.stderr).trim()));
        }
        Ok(output.stdout)
    }
}

/// Installs through core: `hc exec --on <machine>`.
pub struct CoreInstaller {
    catalog: Arc<dyn MachineCatalog>,
    releases: Arc<dyn ReleaseSource>,
    /// One install per machine at a time: a second `machine.add` or `machine.update` waits, then finds ktrl there.
    machines: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl CoreInstaller {
    pub fn new(catalog: Arc<dyn MachineCatalog>, releases: Arc<dyn ReleaseSource>) -> Self {
        CoreInstaller { catalog, releases, machines: Mutex::default() }
    }

    fn machine_lock(&self, machine: &str) -> Arc<Mutex<()>> {
        Arc::clone(crate::lock(&self.machines).entry(machine.to_owned()).or_default())
    }

    /// Sends `bytes` to `part` on `machine`, checks that it runs as this version, then moves it to `path`.
    fn put(&self, machine: &str, path: &str, part: &str, bytes: &[u8], log: &dyn Fn(&str)) -> Result<String, RpcError> {
        let pieces: Vec<&[u8]> = bytes.chunks(PIECE).collect();
        for (i, piece) in pieces.iter().enumerate() {
            let script = if i == 0 { format!("mkdir -p \"$(dirname \"{path}\")\" && cat > \"{part}\"") } else { format!("cat >> \"{part}\"") };
            let sent = self.sh(machine, &script, Some(piece), PIECE_SECS)?;
            if sent.code != Some(0) {
                return Err(install_failed(format!("copying ktrl to {machine} failed: {}", sent.stderr.trim())));
            }
            if pieces.len() > 1 {
                log(&format!("sent {} of {} pieces", i + 1, pieces.len()));
            }
        }
        let verify = format!("test \"$(wc -c < \"{part}\" | tr -d ' ')\" = {} && chmod 755 \"{part}\" && \"{part}\" --version", bytes.len());
        let check = self.sh(machine, &verify, None, PROBE_SECS)?;
        if check.code != Some(0) || !check.stdout.contains(VERSION) {
            return Err(install_failed(format!("the copied ktrl on {machine} did not run as {VERSION}: {:?} {:?}", check.stdout.trim(), check.stderr.trim())));
        }
        let moved = self.sh(machine, &format!("mv -f \"{part}\" \"{path}\""), None, PROBE_SECS)?;
        if moved.code != Some(0) {
            return Err(install_failed(format!("moving ktrl into place on {machine} failed: {}", moved.stderr.trim())));
        }
        Ok(check.stdout.trim().to_owned())
    }

    /// Runs `script` in `sh -c` on `machine` with `input` as its stdin.
    fn sh(&self, machine: &str, script: &str, input: Option<&[u8]>, secs: u64) -> Result<Exec, RpcError> {
        let timeout = secs.to_string();
        let mut args = vec!["exec", "--on", machine, "--json", "--timeout", timeout.as_str()];
        if input.is_some() {
            args.push("-i");
        }
        args.extend(["sh", "-c", script]);
        let output = self.catalog.hc(&args, input, Duration::from_secs(secs + 30)).map_err(|e| install_failed(format!("cannot run hc exec on {machine}: {e}")))?;
        if output.code != 0 {
            return Err(hc_error(&output));
        }
        let raw: RawExec = serde_json::from_str(output.stdout.trim()).map_err(|e| install_failed(format!("hc exec printed something else than its JSON: {e}")))?;
        Ok(raw.decode())
    }

    /// The ktrl build for `platform`: this one when it matches, otherwise the release's.
    fn build_for(&self, machine: &str, platform: &str, log: &dyn Fn(&str)) -> Result<Vec<u8>, RpcError> {
        if own_platform() == Some(platform) {
            return std::env::current_exe().and_then(std::fs::read).map_err(|e| install_failed(format!("cannot read this ktrl to copy it: {e}")));
        }
        let by_hand = || format!("build ktrl {VERSION} for {platform} and copy it to {} on {machine}", remote_ktrl());
        let manifest_url = format!("{}/download/v{VERSION}/latest.json", self.releases.base());
        log(&format!("{machine} is {platform} and this ktrl is not; fetching ktrl {VERSION} for {platform}"));
        let manifest = self.releases.fetch(&manifest_url).map_err(|e| install_failed(format!("ktrl {VERSION} has no release to download ({e}); {}", by_hand())))?;
        let manifest: Manifest = serde_json::from_slice(&manifest).map_err(|e| install_failed(format!("{manifest_url} is not a release manifest: {e}")))?;
        let asset = manifest.ktrl.get(platform).ok_or_else(|| install_failed(format!("ktrl {VERSION} has no release for {platform}; {}", by_hand())))?;
        let bytes = self.releases.fetch(&asset.url).map_err(|e| install_failed(format!("cannot download ktrl for {platform}: {e}")))?;
        if sha256_hex(&bytes) != asset.sha256.to_ascii_lowercase() {
            return Err(install_failed(format!("{} does not match its sha256 in {manifest_url}", asset.url)));
        }
        Ok(bytes)
    }
}

impl Installer for CoreInstaller {
    fn install(&self, machine: &str, log: &dyn Fn(&str)) -> Result<(), RpcError> {
        let lock = self.machine_lock(machine);
        let _one_at_a_time = crate::lock(&lock);
        self.install_ktrl(machine, log)?;
        self.link_core(machine, log)
    }

    fn newest_ktrl(&self, machine: &str) -> Result<Option<KtrlVersion>, RpcError> {
        let listed = self.sh(machine, LIST_KTRL, None, PROBE_SECS)?;
        if listed.code != Some(0) {
            return Err(install_failed(format!("cannot list ktrl on {machine}: {}", listed.stderr.trim())));
        }
        Ok(newest_of(listed.stdout.lines()))
    }

    fn prune(&self, machine: &str, log: &dyn Fn(&str)) -> Result<(), RpcError> {
        let lock = self.machine_lock(machine);
        let _one_at_a_time = crate::lock(&lock);
        let listed = self.sh(machine, LIST_KTRL, None, PROBE_SECS)?;
        if listed.code != Some(0) {
            return Err(install_failed(format!("cannot list ktrl on {machine}: {}", listed.stderr.trim())));
        }
        let older: Vec<&str> = listed.stdout.lines().map(str::trim).filter(|path| is_older_ktrl(path)).collect();
        if older.is_empty() {
            log(&format!("no older ktrl on {machine}"));
            return Ok(());
        }
        let input = older.iter().map(|p| format!("{p}\n")).collect::<String>();
        let removed = self.sh(machine, REMOVE_IDLE, Some(input.as_bytes()), PROBE_SECS)?;
        for line in removed.stdout.lines().filter(|l| !l.trim().is_empty()) {
            log(line.trim());
        }
        if removed.code != Some(0) {
            return Err(install_failed(format!("removing older ktrl on {machine} failed: {}", removed.stderr.trim())));
        }
        Ok(())
    }
}

const LIST_KTRL: &str = r#"for f in "$HOME/.local/share/ktrlr/bin"/ktrl-*; do if test -f "$f"; then echo "$f"; fi; done"#;

/// Removes each path read from stdin unless a process runs it. The paths come
/// on stdin, not as arguments, so this script's own command line never
/// matches one. A daemon runs as `<path> daemon run` or `<path> daemon
/// stdio`, so a line of `ps` that holds the path followed by a space is that
/// binary in use; every line gets a trailing space for a bare `<path>`.
const REMOVE_IDLE: &str = r#"running=$( (ps -eo args= 2>/dev/null || ps -o args=) | sed 's/$/ /') || { echo "cannot list processes" >&2; exit 3; }
test -n "$running" || { echo "ps listed no processes" >&2; exit 3; }
while IFS= read -r f; do
  test -n "$f" || continue
  if printf '%s\n' "$running" | grep -qF -- "$f "; then echo "kept $f: a process runs it"; continue; fi
  rm -f -- "$f" && echo "removed $f"
done"#;

/// Whether `path` names a `ktrl-<version>` older than this one. A newer one
/// may serve a newer hub on the same machine, and anything else there (a part
/// file, a name that is no version) is not ours to judge.
fn is_older_ktrl(path: &str) -> bool {
    let Some(version) = path.rsplit('/').next().and_then(|name| name.strip_prefix("ktrl-")) else { return false };
    match (parse_version(version), parse_version(VERSION)) {
        (Some(theirs), Some(ours)) => theirs < ours,
        _ => false,
    }
}

/// The highest `ktrl-<version>` name among `paths`; part files and other names don't count.
pub(super) fn newest_of<'a>(paths: impl Iterator<Item = &'a str>) -> Option<KtrlVersion> {
    paths.filter_map(|path| parse_version(path.trim().rsplit('/').next()?.strip_prefix("ktrl-")?)).max()
}

/// A ktrl version as numbers. A machine's listing is that machine's text and the link's command line runs in a shell here for a
/// `--via` machine, so only the numbers leave this file, never the path the machine printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct KtrlVersion(u64, u64, u64);

impl std::fmt::Display for KtrlVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

fn parse_version(text: &str) -> Option<KtrlVersion> {
    let mut parts = text.split('.');
    let version = KtrlVersion(parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    parts.next().is_none().then_some(version)
}

/// Links `hc` and `herdr-core` beside ktrl, in `~/.local/share/ktrlr/bin`, the
/// folder a ktrl daemon takes its core from (`pin::pinned_dir`), to the
/// herdr-core core runs there. Links that already work stay. The exec's
/// parent is that machine's core server, so `/proc/$PPID/exe` names its
/// binary on Linux; elsewhere the `hc` or `herdr-core` on PATH, or core's own
/// install folder, `~/.local/bin`.
const LINK_CORE: &str = r#"dir="$HOME/.local/share/ktrlr/bin"
if test -x "$dir/hc" && test -x "$dir/herdr-core"; then echo "kept $(readlink "$dir/hc" || echo "$dir/hc")"; exit 0; fi
core=""
for found in "$(readlink -f "/proc/$PPID/exe" 2>/dev/null)" "$(command -v herdr-core 2>/dev/null)" "$(command -v hc 2>/dev/null)" "$HOME/.local/bin/herdr-core"; do
  case "$found" in "") continue ;; esac
  found=$(readlink -f "$found" 2>/dev/null || echo "$found")
  case "$found" in */herdr-core) if test -x "$found"; then core=$found; break; fi ;; esac
done
if test -z "$core"; then echo "found no herdr-core on this machine" >&2; exit 3; fi
mkdir -p "$dir" && ln -sfn "$core" "$dir/herdr-core" && ln -sfn "$core" "$dir/hc" && echo "linked $core""#;

impl CoreInstaller {
    fn link_core(&self, machine: &str, log: &dyn Fn(&str)) -> Result<(), RpcError> {
        let linked = self.sh(machine, LINK_CORE, None, PROBE_SECS)?;
        if linked.code != Some(0) {
            return Err(install_failed(format!("cannot link hc beside ktrl on {machine}: {}; link it by hand: ln -s <herdr-core> ~/.local/share/ktrlr/bin/hc", linked.stderr.trim())));
        }
        log(&format!("hc on {machine}: {}", linked.stdout.trim()));
        Ok(())
    }

    fn install_ktrl(&self, machine: &str, log: &dyn Fn(&str)) -> Result<(), RpcError> {
        let path = remote_ktrl();
        let probe = self.sh(machine, &format!("uname -sm; test -x \"{path}\" && echo present; exit 0"), None, PROBE_SECS)?;
        let mut lines = probe.stdout.lines();
        let uname = lines.next().unwrap_or("").trim().to_owned();
        log(&format!("{machine}: {uname}"));
        let platform = platform_of(&uname).ok_or_else(|| install_failed(format!("{machine} is {uname:?}, which has no ktrl build; install ktrl {VERSION} there by hand at {path}")))?;
        if lines.any(|l| l.trim() == "present") {
            log(&format!("ktrl {VERSION} is already at {path}"));
            return Ok(());
        }
        let bytes = self.build_for(machine, platform, log)?;
        // Its own part file, so a hub on another machine installing at the same time never writes into this one.
        let part = format!("{path}.part-{:016x}", getrandom::u64().unwrap_or_else(|_| u64::from(std::process::id())));
        log(&format!("copying ktrl ({} MB) to {path}", bytes.len().div_ceil(1 << 20)));
        match self.put(machine, &path, &part, &bytes, log) {
            Ok(version) => {
                log(&format!("installed {version}"));
                Ok(())
            }
            Err(mut error) => {
                let removed = self.sh(machine, &format!("rm -f \"{part}\""), None, PROBE_SECS).is_ok_and(|r| r.code == Some(0));
                if !removed {
                    error.message = format!("{}; {part} is left on {machine}", error.message);
                }
                Err(error)
            }
        }
    }
}

fn install_failed(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, message).detail(serde_json::json!({ "reason": "install_failed" }))
}

/// A platform name as the app updater writes it (`<os>-<arch>`), for this build.
pub(crate) fn own_platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("macos-aarch64"),
        ("macos", "x86_64") => Some("macos-x86_64"),
        ("linux", "aarch64") => Some("linux-aarch64"),
        ("linux", "x86_64") => Some("linux-x86_64"),
        _ => None,
    }
}

/// The platform `uname -sm` describes, when ktrl builds for it.
fn platform_of(uname: &str) -> Option<&'static str> {
    let mut words = uname.split_whitespace();
    match (words.next()?, words.next()?) {
        ("Darwin", "arm64" | "aarch64") => Some("macos-aarch64"),
        ("Darwin", "x86_64") => Some("macos-x86_64"),
        ("Linux", "aarch64" | "arm64") => Some("linux-aarch64"),
        ("Linux", "x86_64" | "amd64") => Some("linux-x86_64"),
        _ => None,
    }
}

/// The part of a release's `latest.json` or a channel's manifest that names its ktrl builds.
#[derive(Deserialize)]
pub(crate) struct Manifest {
    /// The release's version. A channel manifest always has it.
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) ktrl: std::collections::BTreeMap<String, Asset>,
}

#[derive(Deserialize)]
pub(crate) struct Asset {
    pub(crate) url: String,
    pub(crate) sha256: String,
}

/// `hc exec --json`'s answer, as it prints it (output in base64).
#[derive(Deserialize)]
struct RawExec {
    code: Option<i32>,
    #[serde(default)]
    stdout: String,
    #[serde(default)]
    stderr: String,
}

struct Exec {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl RawExec {
    fn decode(self) -> Exec {
        let text = |b64: &str| String::from_utf8_lossy(&STANDARD.decode(b64).unwrap_or_default()).into_owned();
        Exec { code: self.code, stdout: text(&self.stdout), stderr: text(&self.stderr) }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use super::*;
    use crate::machines::catalog::HcOutput;

    /// A machine behind a fake `hc exec --on`: it answers the probe with `uname`, keeps what is written to the part file,
    /// and runs the verify, move and remove steps. `fail_piece` makes that piece's write fail; `rm_fails` makes the cleanup fail.
    #[derive(Default)]
    struct FakeMachine {
        uname: String,
        present: Mutex<bool>,
        fail_piece: Option<usize>,
        rm_fails: bool,
        no_core: bool,
        part: Mutex<Vec<u8>>,
        installed: Mutex<Option<Vec<u8>>>,
        calls: Mutex<Vec<String>>,
        pieces_seen: Mutex<usize>,
    }

    impl FakeMachine {
        fn new(uname: &str) -> Arc<Self> {
            Arc::new(FakeMachine { uname: uname.into(), ..Default::default() })
        }
    }

    fn exec_json(code: i32, stdout: &str) -> HcOutput {
        let json = serde_json::json!({"code": code, "ms": 1, "signal": null, "stderr": "", "stdout": STANDARD.encode(stdout), "timed_out": false, "truncated": false});
        HcOutput { code: 0, stdout: json.to_string(), stderr: String::new() }
    }

    impl MachineCatalog for FakeMachine {
        fn hc(&self, args: &[&str], input: Option<&[u8]>, _timeout: Duration) -> std::io::Result<HcOutput> {
            assert_eq!(&args[..3], ["exec", "--on", "box"]);
            let script = *args.last().unwrap();
            self.calls.lock().unwrap().push(script.to_owned());
            if script.starts_with("uname -sm") {
                let present = *self.present.lock().unwrap();
                return Ok(exec_json(0, &format!("{}\n{}", self.uname, if present { "present\n" } else { "" })));
            }
            if script.contains("cat >") {
                let mut seen = self.pieces_seen.lock().unwrap();
                *seen += 1;
                if self.fail_piece == Some(*seen) {
                    return Ok(exec_json(1, ""));
                }
                // Slow enough that a second install would overlap without the lock.
                std::thread::sleep(Duration::from_millis(20));
                let mut part = self.part.lock().unwrap();
                if script.contains("cat > ") {
                    part.clear();
                }
                part.extend_from_slice(input.unwrap());
                return Ok(exec_json(0, ""));
            }
            if script.starts_with("test ") {
                let size = self.part.lock().unwrap().len();
                return Ok(if script.contains(&format!("= {size} &&")) { exec_json(0, &format!("ktrl {VERSION}\n")) } else { exec_json(1, "") });
            }
            if script.starts_with("mv -f ") {
                *self.installed.lock().unwrap() = Some(std::mem::take(&mut *self.part.lock().unwrap()));
                *self.present.lock().unwrap() = true;
                return Ok(exec_json(0, ""));
            }
            if script.starts_with("rm -f ") {
                return Ok(exec_json(if self.rm_fails { 1 } else { 0 }, ""));
            }
            if script == LIST_KTRL {
                return Ok(exec_json(0, "/home/can/.local/share/ktrlr/bin/ktrl-0.1.9\n/home/can/.local/share/ktrlr/bin/ktrl-0.1.211\n/home/can/.local/share/ktrlr/bin/ktrl-0.1.30.part-00ff\n"));
            }
            if script == LINK_CORE {
                return Ok(if self.no_core { exec_json(3, "") } else { exec_json(0, "linked /home/can/.local/bin/herdr-core") });
            }
            panic!("unexpected script {script}");
        }
    }

    #[derive(Default)]
    struct FakeReleases {
        files: BTreeMap<String, Vec<u8>>,
        fetched: Mutex<Vec<String>>,
    }

    impl ReleaseSource for FakeReleases {
        fn base(&self) -> String {
            "fake://releases".into()
        }

        fn fetch(&self, url: &str) -> Result<Vec<u8>, String> {
            self.fetched.lock().unwrap().push(url.to_owned());
            self.files.get(url).cloned().ok_or_else(|| "404".into())
        }
    }

    fn other_platform() -> (&'static str, &'static str) {
        if own_platform() == Some("linux-x86_64") { ("Linux aarch64", "linux-aarch64") } else { ("Linux x86_64", "linux-x86_64") }
    }

    fn own_uname() -> &'static str {
        match own_platform().unwrap() {
            "macos-aarch64" => "Darwin arm64",
            "macos-x86_64" => "Darwin x86_64",
            "linux-aarch64" => "Linux aarch64",
            _ => "Linux x86_64",
        }
    }

    /// A machine and releases that install it: one of this platform, which gets this build with no download. A Windows
    /// daemon has no machine of its own platform (ktrl builds remotes for macOS and Linux only), so there it is a Linux
    /// machine with a release to fetch.
    fn installable() -> (&'static str, FakeReleases) {
        match own_platform() {
            Some(_) => (own_uname(), FakeReleases::default()),
            None => ("Linux x86_64", release_with("linux-x86_64", b"ktrl", None)),
        }
    }

    fn release_with(platform: &str, build: &[u8], sha: Option<&str>) -> FakeReleases {
        let url = format!("fake://releases/download/v{VERSION}/ktrl-{platform}");
        let manifest = serde_json::json!({"version": VERSION, "targets": {}, "ktrl": {platform: {"url": url, "sha256": sha.map_or_else(|| sha256_hex(build), str::to_owned)}}});
        let mut files = BTreeMap::new();
        files.insert(format!("fake://releases/download/v{VERSION}/latest.json"), manifest.to_string().into_bytes());
        files.insert(url, build.to_vec());
        FakeReleases { files, ..Default::default() }
    }

    fn install(machine: &Arc<FakeMachine>, releases: FakeReleases) -> (Result<(), RpcError>, Arc<FakeReleases>, Vec<String>) {
        let releases = Arc::new(releases);
        let installer = CoreInstaller::new(machine.clone(), releases.clone());
        let log = Mutex::new(Vec::new());
        let outcome = installer.install("box", &|line| log.lock().unwrap().push(line.to_owned()));
        (outcome, releases, log.into_inner().unwrap())
    }

    #[cfg(unix)]
    #[test]
    fn a_machine_of_the_same_platform_gets_this_build_through_core_and_no_download() {
        let machine = FakeMachine::new(own_uname());
        let (outcome, releases, _) = install(&machine, FakeReleases::default());
        outcome.unwrap();
        assert_eq!(machine.installed.lock().unwrap().as_deref(), Some(std::fs::read(std::env::current_exe().unwrap()).unwrap().as_slice()));
        assert!(releases.fetched.lock().unwrap().is_empty());
    }

    #[test]
    fn a_machine_of_another_platform_gets_the_release_build_in_pieces_under_cores_limit() {
        let (uname, platform) = other_platform();
        let machine = FakeMachine::new(uname);
        let build: Vec<u8> = (0..PIECE * 2 + 17).map(|i| (i % 251) as u8).collect();
        let (outcome, _, log) = install(&machine, release_with(platform, &build, None));
        outcome.unwrap();
        assert_eq!(machine.installed.lock().unwrap().as_deref(), Some(build.as_slice()));
        let pieces = machine.calls.lock().unwrap().iter().filter(|c| c.contains("cat >")).count();
        assert_eq!(pieces, 3);
        let calls = machine.calls.lock().unwrap();
        let part = calls.iter().find_map(|c| c.split("cat > \"").nth(1)).unwrap().trim_end_matches('"').to_owned();
        assert!(part.starts_with(&format!("{}.part-", remote_ktrl())), "{part}");
        assert!(calls.iter().all(|c| !c.contains("cat >") || c.contains(&part)), "every piece goes to one part file");
        assert!(log.iter().any(|l| l.contains(&format!("fetching ktrl {VERSION} for {platform}"))), "{log:?}");
    }

    #[test]
    fn no_release_for_the_platform_fails_and_names_the_path_to_install_by_hand() {
        let (uname, platform) = other_platform();
        let machine = FakeMachine::new(uname);
        let error = install(&machine, release_with("plan9-mips", b"x", None)).0.unwrap_err();
        assert_eq!(error.data.detail.as_ref().unwrap()["reason"], "install_failed");
        assert!(error.message.contains(&format!("ktrl {VERSION} has no release for {platform}")) && error.message.contains(&remote_ktrl()), "{}", error.message);
        let error = install(&machine, FakeReleases::default()).0.unwrap_err();
        assert!(error.message.contains("has no release to download") && error.message.contains(&remote_ktrl()), "{}", error.message);
        assert!(machine.installed.lock().unwrap().is_none());
    }

    #[test]
    fn a_download_that_does_not_match_its_sha256_is_not_installed() {
        let (uname, platform) = other_platform();
        let machine = FakeMachine::new(uname);
        let error = install(&machine, release_with(platform, b"tampered", Some(&sha256_hex(b"original")))).0.unwrap_err();
        assert!(error.message.contains("does not match its sha256"), "{}", error.message);
        assert!(machine.calls.lock().unwrap().iter().all(|c| !c.contains("cat >")));
    }

    #[test]
    fn an_unknown_platform_and_an_installed_ktrl_copy_nothing() {
        let machine = FakeMachine::new("MINGW64_NT-10.0 x86_64");
        let error = install(&machine, FakeReleases::default()).0.unwrap_err();
        assert!(error.message.contains("which has no ktrl build"), "{}", error.message);

        let (uname, releases) = installable();
        let machine = Arc::new(FakeMachine { uname: uname.into(), present: Mutex::new(true), ..Default::default() });
        install(&machine, releases).0.unwrap();
        assert_eq!(machine.calls.lock().unwrap().as_slice()[1..], [LINK_CORE.to_owned()], "an installed ktrl still gets hc beside it");
    }

    /// hc-2ya1sqfz: a ktrl daemon takes its core from the folder ktrl is in, so the install links hc there.
    #[test]
    fn the_install_links_hc_beside_ktrl_and_fails_when_the_machine_has_no_core() {
        let (uname, releases) = installable();
        let machine = Arc::new(FakeMachine { uname: uname.into(), present: Mutex::new(true), ..Default::default() });
        let (result, _, lines) = install(&machine, releases);
        result.unwrap();
        assert!(lines.iter().any(|l| l == "hc on box: linked /home/can/.local/bin/herdr-core"), "{lines:?}");

        let (uname, releases) = installable();
        let machine = Arc::new(FakeMachine { uname: uname.into(), present: Mutex::new(true), no_core: true, ..Default::default() });
        let error = install(&machine, releases).0.unwrap_err();
        assert!(error.message.contains("cannot link hc beside ktrl on box"), "{}", error.message);
        assert_eq!(error.data.detail.as_ref().unwrap()["reason"], "install_failed");
    }

    #[test]
    fn a_failed_piece_removes_the_part_file_and_installs_nothing() {
        let (uname, releases) = installable();
        let machine = Arc::new(FakeMachine { uname: uname.into(), fail_piece: Some(1), ..Default::default() });
        let error = install(&machine, releases).0.unwrap_err();
        assert!(error.message.contains("copying ktrl to box failed") && !error.message.contains("is left on"), "{}", error.message);
        let calls = machine.calls.lock().unwrap();
        assert!(calls.last().unwrap().starts_with(&format!("rm -f \"{}.part-", remote_ktrl())), "{calls:?}");
        assert!(machine.installed.lock().unwrap().is_none());
    }

    #[test]
    fn a_part_file_that_cannot_be_removed_is_named_in_the_error() {
        let (uname, releases) = installable();
        let machine = Arc::new(FakeMachine { uname: uname.into(), fail_piece: Some(1), rm_fails: true, ..Default::default() });
        let error = install(&machine, releases).0.unwrap_err();
        assert!(error.message.contains(&format!("{}.part-", remote_ktrl())) && error.message.ends_with("is left on box"), "{}", error.message);
        assert_eq!(error.data.detail.as_ref().unwrap()["reason"], "install_failed");
    }

    #[test]
    fn two_installs_for_one_machine_upload_once() {
        let (uname, releases) = installable();
        let machine = FakeMachine::new(uname);
        let installer = Arc::new(CoreInstaller::new(machine.clone(), Arc::new(releases)));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let installer = Arc::clone(&installer);
                std::thread::spawn(move || installer.install("box", &|_| {}))
            })
            .collect();
        for t in threads {
            t.join().unwrap().unwrap();
        }
        let uploads = machine.calls.lock().unwrap().iter().filter(|c| c.contains("cat > ")).count();
        assert_eq!(uploads, 1, "the second install waited and found ktrl there");
    }

    #[test]
    fn uname_names_map_to_the_updater_platform_names() {
        assert_eq!(platform_of("Linux x86_64"), Some("linux-x86_64"));
        assert_eq!(platform_of("Linux aarch64"), Some("linux-aarch64"));
        assert_eq!(platform_of("Darwin arm64"), Some("macos-aarch64"));
        assert_eq!(platform_of("FreeBSD amd64"), None);
        assert_eq!(platform_of(""), None);
    }

    /// A machine whose `hc exec` runs the script in a real `sh` on this computer, with `HOME` at `home`.
    struct LocalSh {
        home: std::path::PathBuf,
    }

    impl MachineCatalog for LocalSh {
        fn hc(&self, args: &[&str], input: Option<&[u8]>, _timeout: Duration) -> std::io::Result<HcOutput> {
            use std::io::Write;
            let mut sh = std::process::Command::new("sh");
            sh.args(["-c", args.last().unwrap()]).env("HOME", &self.home);
            sh.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
            let mut child = spawn::spawn(&mut sh)?;
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(input.unwrap_or_default())?;
            drop(stdin);
            let out = child.wait_with_output()?;
            let json = serde_json::json!({"code": out.status.code(), "stdout": STANDARD.encode(&out.stdout), "stderr": STANDARD.encode(&out.stderr)});
            Ok(HcOutput { code: 0, stdout: json.to_string(), stderr: String::new() })
        }
    }

    #[test]
    fn the_newest_ktrl_on_a_machine_is_found_by_version_not_by_name() {
        let installer = CoreInstaller::new(FakeMachine::new("Linux x86_64"), Arc::new(FakeReleases::default()));
        assert_eq!(installer.newest_ktrl("box").unwrap(), Some(KtrlVersion(0, 1, 211)), "0.1.211 after 0.1.9; a part file never");
        assert_eq!(newest_of(["/b/ktrl", "/b/ktrl-latest", "/b/ktrl-1.0.0.part-1"].into_iter()), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_via_machines_listing_cannot_run_a_command_on_the_hub() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran-on-the-hub");
        let line = format!("/x'; touch {}; echo '/ktrl-99.0.0", marker.display());
        let ktrl = newest_of([line.as_str()].into_iter()).expect("the name parses");
        let argv = super::super::catalog::with_remote_ktrl(&super::super::catalog::transport_argv("true", true), ktrl);
        spawn::output(&mut super::super::catalog::transport_command(&argv).unwrap()).unwrap();
        assert!(!marker.exists(), "the machine's listing ran a command on this computer");
    }

    #[test]
    fn only_ktrl_versions_older_than_this_one_are_pruned() {
        assert!(is_older_ktrl("/home/a/.local/share/ktrlr/bin/ktrl-0.0.1"));
        assert!(!is_older_ktrl(&format!("/b/ktrl-{VERSION}")));
        assert!(!is_older_ktrl("/b/ktrl-99.0.0"), "a newer ktrl may serve a newer hub");
        assert!(!is_older_ktrl("/b/ktrl-0.0.1.part-00ff"));
        assert!(!is_older_ktrl("/b/ktrl-latest"));
        assert!(!is_older_ktrl("/b/ktrl"));
        assert!(is_older_ktrl("/b/ktrl-0.9.99") == (parse_version(VERSION).unwrap() > KtrlVersion(0, 9, 99)));
    }

    // Prune runs sh and ps on the remote machine, which is Linux or macOS: LocalSh stands in for it here.
    #[cfg(unix)]
    #[test]
    fn prune_removes_older_idle_ktrl_and_keeps_the_running_current_newer_and_part_files() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join(".local/share/ktrlr/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let running = bin.join("ktrl-0.0.1");
        // A script, not a copy of /bin/sleep: macOS kills a copied system binary at random. ps shows it as `/bin/sh <path> 30`.
        std::fs::write(&running, "#!/bin/sh\nsleep \"$1\"\n").unwrap();
        std::fs::set_permissions(&running, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let mut keep = vec![running.clone()];
        for name in [format!("ktrl-{VERSION}"), "ktrl-99.0.0".into(), format!("ktrl-{VERSION}.part-00ff")] {
            std::fs::write(bin.join(&name), b"").unwrap();
            keep.push(bin.join(name));
        }
        let idle = bin.join("ktrl-0.0.2");
        std::fs::write(&idle, b"").unwrap();
        let mut sleeper = spawn::spawn(std::process::Command::new(&running).arg("30")).unwrap();
        // Until the child has exec'd, ps shows it with the test's own command line.
        let shown = (0..200).any(|_| {
            let ps = spawn::output(std::process::Command::new("ps").args(["-o", "args=", "-p", &sleeper.id().to_string()])).unwrap();
            String::from_utf8_lossy(&ps.stdout).contains(&*running.to_string_lossy()) || {
                std::thread::sleep(Duration::from_millis(10));
                false
            }
        });
        assert!(shown, "ps never showed the sleeper");

        let installer = CoreInstaller::new(Arc::new(LocalSh { home: home.path().into() }), Arc::new(FakeReleases::default()));
        let log = Mutex::new(Vec::new());
        let outcome = installer.prune("box", &|line| log.lock().unwrap().push(line.to_owned()));
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        outcome.unwrap();

        let log = log.into_inner().unwrap();
        assert!(!idle.exists(), "{log:?}");
        for path in &keep {
            assert!(path.exists(), "{} was removed: {log:?}", path.display());
        }
        assert!(log.contains(&format!("removed {}", idle.display())), "{log:?}");
        assert!(log.contains(&format!("kept {}: a process runs it", running.display())), "{log:?}");
    }

    #[test]
    fn prune_with_nothing_older_runs_no_removal() {
        let home = tempfile::tempdir().unwrap();
        let installer = CoreInstaller::new(Arc::new(LocalSh { home: home.path().into() }), Arc::new(FakeReleases::default()));
        let log = Mutex::new(Vec::new());
        installer.prune("box", &|line| log.lock().unwrap().push(line.to_owned())).unwrap();
        assert_eq!(log.into_inner().unwrap(), vec!["no older ktrl on box".to_owned()]);
    }
}
