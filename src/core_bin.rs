//! Finding herdr-core (`hc`) for this app. The app doesn't carry one: it
//! installs one pinned core release (`distribution/core-pin`) into
//! `~/.local/share/ktrlr/core/<version>` and links `hc` to it in
//! `~/.local/share/ktrlr/bin`.
//!
//! Where it looks, in order: `core` in settings.json, then that `bin` folder. It
//! never takes an `hc` from PATH: that one may belong to another herdr-core
//! client at another version. A candidate counts only if `--version` says
//! `hc …`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

#[cfg(any(target_os = "macos", all(test, unix)))]
mod cli_link;

static BIN: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg(target_os = "macos")]
pub fn install_cli_link() {
    if let Err(e) = std::thread::Builder::new()
        .name("cli-link".into())
        .spawn(|| {
            let result = std::env::current_exe()
                .and_then(|exe| cli_link::ensure(&crate::mods::home(), &exe));
            if let Err(e) = result {
                tracing::warn!("cannot install ktrlr CLI link: {e}");
            }
        })
    {
        tracing::warn!("cannot start ktrlr CLI setup: {e}");
    }
}

/// The core the app runs (`hc` until one is found).
pub fn path() -> PathBuf {
    BIN.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .unwrap_or_else(|| PathBuf::from("hc"))
}

/// A command that runs the active `herdr-core` (on the host or inside WSL).
pub fn command() -> Command {
    let bin = path();
    if crate::wsl::active().is_some() {
        crate::wsl::command(bin, None)
    } else {
        crate::spawn::command(bin)
    }
}

/// How long `hc connect` may take to answer hello through WSL, which can hang
/// while the distribution starts.
const WSL_HELLO_TIMEOUT: Duration = Duration::from_secs(45);

/// Connects to the active core, starting it if needed.
pub fn connect() -> anyhow::Result<std::sync::Arc<core_client::Core>> {
    let distro = crate::wsl::active();
    let options = core_client::ConnectOptions {
        hello_timeout: distro.as_ref().map(|_| WSL_HELLO_TIMEOUT),
    };
    match core_client::Core::connect(command(), options) {
        Ok(core) => {
            crate::wsl::keep_awake(true);
            Ok(core)
        }
        Err(error) => match (error.downcast_ref::<core_client::HelloTimeout>(), distro) {
            (Some(timeout), Some(distro)) => Err(core_client::ConnectError(format!(
                "herdr-core in WSL ({distro}) did not respond within {} seconds. Try again once the distribution is ready.",
                timeout.0.as_secs(),
            )).into()),
            _ => Err(error),
        },
    }
}

/// Uses this core from now on, and puts its folder on PATH ahead of any
/// other `hc`, so mods' `hc()` and anything the app runs find the same one.
pub fn use_core(bin: PathBuf) {
    if crate::wsl::active().is_some() {
        if let Some(dir) = bin.parent() {
            crate::wsl::prepend_path(dir);
        }
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        if let Some(joined) = path_for_core(&path, &bin, &hc_names()) {
            // SAFETY: set once at start, before other threads read the environment.
            unsafe { std::env::set_var("PATH", joined) };
        }
    }
    *BIN.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(bin);
}

/// PATH where `hc` finds `bin`, or None if it already does. The folder goes
/// just before the first entry that may hold another `hc`, so NixOS keeps
/// /run/wrappers/bin ahead of it.
fn path_for_core(
    path: &std::ffi::OsStr,
    bin: &Path,
    hc_names: &[String],
) -> Option<std::ffi::OsString> {
    let dir = bin.parent()?;
    let dirs: Vec<PathBuf> = if path.is_empty() {
        Vec::new()
    } else {
        std::env::split_paths(path).collect()
    };
    // Relative entries (``, `.`) are another folder in each pane: assume an `hc` there.
    // Shells pick different names, so another folder is ours only if every `hc` in it is the core.
    let hcs_in = |d: &Path| {
        hc_names
            .iter()
            .map(|name| d.join(name))
            .filter(|hc| hc.is_file())
            .collect::<Vec<_>>()
    };
    let stop = dirs
        .iter()
        .position(|d| d.is_relative() || !hcs_in(d).is_empty());
    if let Some(d) = stop.map(|i| &dirs[i])
        && d.is_absolute()
        && (d == dir
            || bin.canonicalize().is_ok_and(|core| {
                hcs_in(d)
                    .iter()
                    .all(|hc| hc.canonicalize().is_ok_and(|hc| hc == core))
            }))
    {
        return None;
    }
    let (before, after) = dirs.split_at(stop.unwrap_or(0));
    let others = |d: &&PathBuf| *d != dir;
    let dirs = before
        .iter()
        .filter(others)
        .map(PathBuf::as_path)
        .chain([dir])
        .chain(after.iter().filter(others).map(PathBuf::as_path));
    std::env::join_paths(dirs).ok()
}

/// The file names a shell runs for `hc`.
fn hc_names() -> Vec<String> {
    if cfg!(windows) {
        pathext_names(&std::env::var("PATHEXT").unwrap_or_default())
    } else {
        vec!["hc".into()]
    }
}

/// Windows shells try each PATHEXT extension, and PowerShell also runs
/// `.ps1` scripts, so an earlier `hc.cmd` or `hc.ps1` wins over our `hc.exe`.
fn pathext_names(pathext: &str) -> Vec<String> {
    let pathext = if pathext.trim().is_empty() {
        ".COM;.EXE;.BAT;.CMD"
    } else {
        pathext
    };
    let exts = pathext
        .split(';')
        .map(str::trim)
        .filter(|ext| !ext.is_empty());
    exts.chain([".ps1"])
        .map(|ext| format!("hc{}", ext.to_ascii_lowercase()))
        .collect()
}

/// Finder and Dock launches don't inherit the person's shell PATH.
#[cfg(target_os = "macos")]
pub fn fill_path() {
    if std::os::unix::process::parent_id() != 1 {
        return;
    }
    let home = crate::mods::home();
    let current = std::env::var_os("PATH").unwrap_or_default();
    if let Some(path) = merged_path(
        login_shell_path().as_deref(),
        &usual_dirs(&home)[..3],
        &current,
    ) {
        // SAFETY: called at startup, before other threads read the environment.
        unsafe { std::env::set_var("PATH", path) };
    }
}

#[cfg(any(target_os = "macos", test))]
fn merged_path(
    login: Option<&std::ffi::OsStr>,
    usual: &[PathBuf],
    current: &std::ffi::OsStr,
) -> Option<std::ffi::OsString> {
    let mut dirs: Vec<PathBuf> = login
        .map(|path| dirs_on(path).collect())
        .unwrap_or_default();
    dirs.extend_from_slice(usual);
    dirs.extend(dirs_on(current));
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|dir| seen.insert(dir.clone()));
    std::env::join_paths(dirs).ok()
}

/// `hc X.Y.Z` if this binary is herdr-core and runs.
pub fn version(bin: &Path) -> Option<String> {
    if crate::wsl::active().is_some() {
        return crate::wsl::version(bin).ok().flatten();
    }
    let out = crate::spawn::command(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && text.starts_with("hc ")).then_some(text)
}

/// The first herdr-core found, or None; WSL reachability failures remain errors.
pub fn find(configured: Option<&str>) -> Result<Option<PathBuf>, String> {
    if crate::wsl::active().is_some() {
        return crate::wsl::find_core(configured);
    }
    Ok(find_host(configured))
}

fn find_host(configured: Option<&str>) -> Option<PathBuf> {
    let home = crate::mods::home();
    let pick = |candidates: Vec<PathBuf>| {
        candidates
            .into_iter()
            .filter(|c| c.is_file())
            .find(|c| version(c).is_some())
    };
    if let Some(found) = pick(
        configured
            .map(|c| vec![expand(c, &home)])
            .unwrap_or_default(),
    ) {
        return Some(found);
    }
    // Tests: KTRLR_CORE_DIRS replaces every place Ktrlr would look.
    if let Some(dirs) = std::env::var_os("KTRLR_CORE_DIRS") {
        return pick(
            std::env::split_paths(&dirs)
                .flat_map(|d| names(&d))
                .collect(),
        );
    }
    pick(names(&pinned_dir(&home)).into())
}

/// The folder with the `hc` and `herdr-core` links to the pinned core.
pub fn pinned_dir(home: &Path) -> PathBuf {
    core_client::pin::pinned_dir(home)
}

/// The one core release this app installs. It may be newer than the oldest
/// core the app accepts (`core_client::compat::core_min`).
pub fn pinned_version() -> &'static str {
    core_client::pin::pinned_version()
}

fn expand(p: &str, home: &Path) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(p),
    }
}

fn names(dir: &Path) -> [PathBuf; 2] {
    let exe = std::env::consts::EXE_SUFFIX;
    [
        dir.join(format!("herdr-core{exe}")),
        dir.join(format!("hc{exe}")),
    ]
}

fn dirs_on(path: &std::ffi::OsStr) -> impl Iterator<Item = PathBuf> + '_ {
    std::env::split_paths(path)
}

/// Where people install tools: the first three also go on the app's PATH.
fn usual_dirs(home: &Path) -> Vec<PathBuf> {
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Local"));
        return vec![local.join("Programs/herdr-core"), home.join(".cargo/bin")];
    }
    vec![
        home.join(".local/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        home.join(".local/share/mise/shims"),
        home.join(".nix-profile/bin"),
        PathBuf::from("/run/current-system/sw/bin"),
        home.join(".cargo/bin"),
    ]
}

/// The PATH the person's login shell sets up, or None if it doesn't answer quickly.
fn login_shell_path() -> Option<std::ffi::OsString> {
    if cfg!(windows) {
        return None;
    }
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let mut child = crate::spawn::detached_command(shell)
        .args(["-lc", "printf 'ktrlr-path[%s]ktrlr-path' \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // A slow or interactive shell profile must not hold up the app.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if child.try_wait().ok()?.is_some() {
            break;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut out = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut out).ok()?;
    login_path_answer(&out)
}

type Env = Vec<(std::ffi::OsString, std::ffi::OsString)>;

static LOGIN_ENV: std::sync::OnceLock<Option<Env>> = std::sync::OnceLock::new();
static LOGIN_ENV_STARTED: std::sync::Once = std::sync::Once::new();

/// Starts capturing the person's shell environment on a thread, once.
pub fn start_login_env() {
    LOGIN_ENV_STARTED.call_once(|| {
        std::thread::spawn(|| {
            let shell =
                (!cfg!(windows) && crate::wsl::active().is_none()).then(|| crate::window::shell());
            let env = shell.and_then(|shell| {
                let login = cfg!(target_os = "macos");
                let found = capture_env(Path::new(&shell), login, Duration::from_secs(5));
                if let Err(e) = &found {
                    tracing::warn!("mods run programs with the app's environment: {e}");
                }
                found.ok()
            });
            let _ = LOGIN_ENV.set(env);
        });
    });
}

/// The environment the person's interactive shell sets up (a login shell on macOS, as
/// launchers start one), so a program a mod runs finds what their profile and rc files
/// put on PATH even when the app started from the Dock. None on Windows, under WSL, or
/// when the shell fails or takes longer than `wait` in all: then the app's own applies.
pub fn login_env(wait: Duration) -> Option<&'static Env> {
    start_login_env();
    let deadline = std::time::Instant::now() + wait;
    loop {
        if let Some(env) = LOGIN_ENV.get() {
            return env.as_ref();
        }
        if std::time::Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

const ENV_PROBE: &str = "printf 'ktrlr-env['; env -0; printf ']ktrlr-env'";

fn capture_env(shell: &Path, login: bool, limit: Duration) -> Result<Env, String> {
    let mut child = crate::spawn::detached_command(shell)
        .args([if login { "-lic" } else { "-ic" }, ENV_PROBE])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", shell.display()))?;
    let mut stdout = child.stdout.take().ok_or("no shell output")?;
    // Drained on its own thread: a large environment can fill the pipe before the shell exits.
    let read = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = std::io::Read::read_to_end(&mut stdout, &mut out);
        out
    });
    let deadline = std::time::Instant::now() + limit;
    loop {
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            break;
        }
        if std::time::Instant::now() > deadline {
            // The shell leads its own session (detached_command): end what its rc files started too.
            #[cfg(unix)]
            unsafe {
                libc::killpg(child.id() as i32, libc::SIGKILL)
            };
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "{} took longer than {} s to start",
                shell.display(),
                limit.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    env_answer(&read.join().unwrap_or_default())
        .ok_or_else(|| format!("{} did not print its environment", shell.display()))
}

/// The variables inside the probe's frame. A chatty rc file prints around it; the
/// shell's own bookkeeping (where it was, how deep) is not the program's.
fn env_answer(out: &[u8]) -> Option<Env> {
    const OPEN: &[u8] = b"ktrlr-env[";
    const CLOSE: &[u8] = b"]ktrlr-env";
    let start = out.windows(OPEN.len()).position(|w| w == OPEN)? + OPEN.len();
    let end = out.windows(CLOSE.len()).rposition(|w| w == CLOSE)?;
    let vars: Env = out
        .get(start..end)?
        .split(|b| *b == 0)
        .filter_map(|entry| {
            let eq = entry.iter().position(|b| *b == b'=').filter(|i| *i > 0)?;
            let (k, v) = (&entry[..eq], &entry[eq + 1..]);
            (!matches!(k, b"PWD" | b"OLDPWD" | b"SHLVL" | b"_")).then(|| (os_bytes(k), os_bytes(v)))
        })
        .collect();
    vars.iter().any(|(k, _)| k == "PATH").then_some(vars)
}

#[cfg(unix)]
fn os_bytes(b: &[u8]) -> std::ffi::OsString {
    <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b).to_owned()
}

#[cfg(not(unix))]
fn os_bytes(b: &[u8]) -> std::ffi::OsString {
    String::from_utf8_lossy(b).into_owned().into()
}

/// The PATH inside the probe's frame: a chatty profile prints around it, and a shell that
/// doesn't speak sh (nushell) answers an error, nothing, or `$PATH` literally.
fn login_path_answer(out: &str) -> Option<std::ffi::OsString> {
    let (_, rest) = out.split_once("ktrlr-path[")?;
    let (path, _) = rest.rsplit_once("]ktrlr-path")?;
    (!path.is_empty() && path != "$PATH").then(|| path.into())
}

const RELEASES: &str = "https://releases.herdr.dev";

fn releases() -> String {
    std::env::var("HERDR_RELEASES_URL").unwrap_or_else(|_| RELEASES.into())
}

/// Installs the pinned core release and returns the `hc` to run. ktrlr
/// unpacks the release itself into `~/.local/share/ktrlr/core`: core's own
/// installer always puts its macOS app bundle in the shared
/// `~/.local/share/herdr-core`, where another herdr-core client would get
/// ktrlr's version, and on Windows it is a script from herdr's server that
/// ktrlr would run. WSL still uses core's installer inside the distro.
pub fn install() -> Result<PathBuf, String> {
    let releases = releases();
    if crate::wsl::active().is_some() {
        return crate::wsl::install_core(&releases);
    }
    install_pinned(&releases, &install_root(), pinned_version())
}

/// `~/.local/share/ktrlr`: the pinned core goes in `core/` and its links in `bin/`.
pub fn install_root() -> PathBuf {
    crate::mods::home().join(".local/share/ktrlr")
}

#[derive(serde::Deserialize)]
struct CoreManifest {
    targets: std::collections::BTreeMap<String, CoreDownload>,
}

#[derive(serde::Deserialize)]
struct CoreDownload {
    url: String,
    sha256: String,
}

/// The release target name core's manifests use, e.g. `macos-aarch64`.
fn release_target() -> String {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        std::env::consts::OS
    };
    format!("{os}-{}", std::env::consts::ARCH)
}

/// Unpacks core `version` into `<root>/core/<version>` and points
/// `<root>/bin/herdr-core` and `<root>/bin/hc` at it. A version already
/// unpacked is reused. Returns `<root>/bin/hc`.
fn install_pinned(releases: &str, root: &Path, version: &str) -> Result<PathBuf, String> {
    install_pinned_checked(releases, root, version, self::version)
}

/// `install_pinned` with `runs` in place of `version`, so a test can check the unpack and the links without an
/// executable that answers `hc X`, which a Windows test cannot write as a script.
fn install_pinned_checked(
    releases: &str,
    root: &Path,
    version: &str,
    runs: impl Fn(&Path) -> Option<String>,
) -> Result<PathBuf, String> {
    let dest = root.join("core").join(version);
    let binary = if cfg!(target_os = "macos") {
        dest.join("Herdr Core.app/Contents/MacOS/herdr-core")
    } else {
        dest.join(format!("herdr-core{}", std::env::consts::EXE_SUFFIX))
    };
    if runs(&binary).is_none() {
        let manifest =
            crate::update::curl_text(&format!("{releases}/core/{version}/manifest.json"))?;
        let manifest: CoreManifest =
            serde_json::from_str(&manifest).map_err(|e| format!("core {version} manifest: {e}"))?;
        let target = release_target();
        let download = manifest
            .targets
            .get(&target)
            .ok_or_else(|| format!("core {version} has no build for {target}"))?;
        unpack_core(download, &root.join("core"), &dest, releases == RELEASES)?;
        runs(&binary).ok_or_else(|| {
            format!(
                "core {version} was unpacked, but {} doesn't run",
                binary.display()
            )
        })?;
    }
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    for name in ["herdr-core", "hc"] {
        replace_link(&binary, &bin.join(name))?;
    }
    // The Windows core loads conpty/ from beside the exe that runs, and bin/ holds copies, not links.
    #[cfg(windows)]
    replace_tree(&dest.join("conpty"), &bin.join("conpty"))?;
    Ok(bin.join(format!("hc{}", std::env::consts::EXE_SUFFIX)))
}

fn unpack_core(
    download: &CoreDownload,
    core_dir: &Path,
    dest: &Path,
    official: bool,
) -> Result<(), String> {
    let work = core_dir.join(format!(".download-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let result = (|| {
        let archive = work.join(if cfg!(windows) {
            "core.zip"
        } else {
            "core.tar.gz"
        });
        crate::update::run(
            crate::spawn::command("curl")
                .args(["-fsSL", "--max-time", "600", "-o"])
                .arg(&archive)
                .arg(&download.url),
        )?;
        let bytes = std::fs::read(&archive).map_err(|e| e.to_string())?;
        if crate::update::sha256(&bytes) != download.sha256.to_ascii_lowercase() {
            return Err("the core download is damaged (checksum mismatch)".to_owned());
        }
        let unpacked = work.join("unpacked");
        std::fs::create_dir_all(&unpacked).map_err(|e| e.to_string())?;
        if cfg!(windows) {
            // The Windows release is a flat zip: herdr-core.exe with the conpty/ it loads beside it. Windows' own
            // bsdtar reads zip; a Git Bash tar earlier on PATH does not.
            let tar = std::env::var_os("SystemRoot")
                .map(|root| PathBuf::from(root).join("System32/tar.exe"))
                .unwrap_or_else(|| "tar".into());
            crate::update::run(
                crate::spawn::command(tar)
                    .arg("-xf")
                    .arg(&archive)
                    .arg("-C")
                    .arg(&unpacked),
            )?;
            if !unpacked.join("herdr-core.exe").is_file() {
                return Err("core release has no herdr-core.exe".to_owned());
            }
        } else {
            crate::update::run(
                crate::spawn::command("tar")
                    .arg("-xzf")
                    .arg(&archive)
                    .arg("-C")
                    .arg(&work),
            )?;
            let part = if cfg!(target_os = "macos") {
                "Herdr Core.app"
            } else {
                "herdr-core"
            };
            std::fs::rename(work.join(part), unpacked.join(part))
                .map_err(|e| format!("core release has no {part}: {e}"))?;
        }
        #[cfg(target_os = "macos")]
        if official {
            crate::update::run(
                Command::new("/usr/bin/codesign")
                    .args(["--verify", "--strict", "-R", CORE_SIGNATURE])
                    .arg(unpacked.join("Herdr Core.app")),
            )
            .map_err(|e| format!("not a signed herdr-core release: {e}"))?;
        }
        #[cfg(not(target_os = "macos"))]
        let _ = official;
        let _ = std::fs::remove_dir_all(dest);
        std::fs::rename(&unpacked, dest).map_err(|e| format!("{}: {e}", dest.display()))
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

/// The code signature of herdr-core's own macOS releases.
#[cfg(target_os = "macos")]
const CORE_SIGNATURE: &str = "=identifier \"dev.herdr.core\" and anchor apple generic and certificate leaf[subject.OU] = \"2W9652Q7QR\"";

/// Swaps `link` to point at `target` in one rename, so a running `hc` never
/// sees it missing.
#[cfg(unix)]
fn replace_link(target: &Path, link: &Path) -> Result<(), String> {
    let staged = link.with_extension("new");
    let _ = std::fs::remove_file(&staged);
    std::os::unix::fs::symlink(target, &staged)
        .map_err(|e| format!("{}: {e}", staged.display()))?;
    std::fs::rename(&staged, link).map_err(|e| format!("{}: {e}", link.display()))
}

/// Windows has no symlinks without Developer Mode, so `link.exe` is a copy. A running exe or a loaded DLL cannot be
/// written but can be renamed: the old copy moves aside, and goes once nothing runs it.
#[cfg(windows)]
fn replace_link(target: &Path, link: &Path) -> Result<(), String> {
    replace_file(target, &link.with_extension("exe"))
}

#[cfg(windows)]
fn replace_file(from: &Path, to: &Path) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", to.display());
    let staged = to.with_extension("new");
    std::fs::copy(from, &staged).map_err(err)?;
    if to.exists() {
        let aside = to.with_extension(format!("old-{}", std::process::id()));
        std::fs::rename(to, &aside).map_err(err)?;
        let _ = std::fs::remove_file(&aside);
    }
    std::fs::rename(&staged, to).map_err(err)
}

#[cfg(windows)]
fn replace_tree(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    for entry in std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let target = to.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            replace_tree(&entry.path(), &target)?;
        } else {
            replace_file(&entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Brings the core to the pinned release (terminals kept). Ok: the version it
/// runs now. Err: what went wrong.
pub fn update() -> Result<String, String> {
    if crate::wsl::active().is_some() {
        return update_to(Some(pinned_version()));
    }
    install()?;
    let out = command()
        .args(["server", "restart", "--json"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot restart the core: {e}"))?;
    if !out.status.success() {
        return Err(core_error(&out.stderr));
    }
    version(&path()).ok_or_else(|| "the core doesn't run after the update".into())
}

/// `hc update --version X`: at least X (a newer core stays). Cores before 0.1.5 lack it.
fn update_to(at_least: Option<&str>) -> Result<String, String> {
    let mut cmd = command();
    cmd.args(["update", "--json"]);
    if let Some(v) = at_least {
        cmd.args(["--version", v]);
    }
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run hc update: {e}"))?;
    let reply: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    if out.status.success() {
        return Ok(reply
            .get("now")
            .and_then(|v| v.as_str())
            .unwrap_or("the latest")
            .to_owned());
    }
    Err(core_error(&out.stderr))
}

fn core_error(stderr: &[u8]) -> String {
    let err: serde_json::Value = serde_json::from_slice(stderr).unwrap_or_default();
    let message = err
        .pointer("/error/message")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let hint = err
        .pointer("/error/hint")
        .and_then(|v| v.as_str())
        .map(|h| format!(" ({h})"))
        .unwrap_or_default();
    message
        .map(|m| m + &hint)
        .unwrap_or_else(|| String::from_utf8_lossy(stderr).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shell_environment_is_the_variables_inside_the_frame() {
        let out = b"motd\nktrlr-env[PATH=/a:/b\0X=1=2\0EMPTY=\0PWD=/x\0SHLVL=2\0_=/usr/bin/env\0noequals\0=bad\0]ktrlr-env\n";
        let env = env_answer(out).unwrap();
        let pairs: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| (k.to_string_lossy().into(), v.to_string_lossy().into()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("PATH".into(), "/a:/b".into()),
                ("X".into(), "1=2".into()),
                ("EMPTY".into(), "".into())
            ]
        );
        assert!(
            env_answer(b"ktrlr-env[X=1\0]ktrlr-env").is_none(),
            "no PATH: not a real answer"
        );
        assert!(env_answer(b"Error: nu::parser").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_environment_capture_survives_chatty_slow_and_broken_shells() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ktrlr-login-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shell = |name: &str, body: &str| {
            let p = dir.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let chatty = shell(
            "chatty",
            "echo 'Last login: today'; export KTRLR_FROM_RC=yes; exec /bin/sh -c \"$2\"",
        );
        let env = capture_env(&chatty, true, Duration::from_secs(5)).unwrap();
        assert!(
            env.iter().any(|(k, v)| k == "KTRLR_FROM_RC" && v == "yes"),
            "{env:?}"
        );
        assert!(env.iter().any(|(k, _)| k == "PATH"));

        let started = std::time::Instant::now();
        let hangs = shell("hangs", "sleep 30");
        assert!(capture_env(&hangs, true, Duration::from_millis(300)).is_err());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a hanging shell is given up on"
        );

        assert!(capture_env(&shell("fails", "exit 1"), true, Duration::from_secs(5)).is_err());
        assert!(capture_env(&dir.join("missing"), true, Duration::from_secs(5)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_login_shell_answer_is_the_path_inside_the_frame() {
        for path in [
            "/opt/homebrew/bin:/usr/bin::/bin",
            ".:/custom/agents/bin:/usr/bin",
            "~/bin:/opt/$x/bin:bin",
            ":/usr/bin:",
            ":",
        ] {
            let framed = format!("Welcome!\nktrlr-path[{path}]ktrlr-path\nbye\n");
            assert_eq!(
                login_path_answer(&framed).as_deref(),
                Some(std::ffi::OsStr::new(path)),
                "{path:?}"
            );
        }
        // What nushell answers, a shell that printed nothing, and an unexpanded PATH.
        for garbage in [
            "Error: nu::parser::missing_flag_param",
            "",
            "/usr/bin:/bin",
            "ktrlr-path[]ktrlr-path",
            "ktrlr-path[$PATH]ktrlr-path",
        ] {
            assert_eq!(login_path_answer(garbage), None, "{garbage:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_the_pinned_folder_counts_not_path() {
        const CHILD: &str = "KTRLR_TEST_PINNED_CORE";
        use std::os::unix::fs::PermissionsExt;
        let fake_hc = |dir: &Path| {
            std::fs::create_dir_all(dir).unwrap();
            let hc = dir.join("hc");
            std::fs::write(&hc, "#!/bin/sh\necho hc 0.1.23\n").unwrap();
            std::fs::set_permissions(&hc, std::fs::Permissions::from_mode(0o755)).unwrap();
            hc
        };
        if std::env::var_os(CHILD).is_none() {
            let root =
                std::env::temp_dir().join(format!("ktrlr-pinned-core-{}", std::process::id()));
            let on_path = root.join("path");
            fake_hc(&on_path);
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "core_bin::tests::only_the_pinned_folder_counts_not_path",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("PATH", format!("{}:/usr/bin:/bin", on_path.display()))
                .env_remove("KTRLR_CORE_DIRS")
                .output()
                .unwrap();
            std::fs::remove_dir_all(&root).unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        assert_eq!(find_host(None), None, "an hc on PATH must not be used");
        let pinned = fake_hc(&pinned_dir(&crate::mods::home()));
        assert_eq!(find_host(None), Some(pinned));
    }

    #[cfg(unix)]
    #[test]
    fn setup_can_replace_an_unusable_core_before_reconnecting() {
        const CHILD: &str = "KTRLR_TEST_RESELECT_CORE";
        if std::env::var_os(CHILD).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "core_bin::tests::setup_can_replace_an_unusable_core_before_reconnecting",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("herdr-core-reselect-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let bad = root.join("bad-hc");
        std::fs::write(&bad, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo hc 0.1.18; exit; fi\nread hello\necho unusable >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o755)).unwrap();
        for replacement in ["chosen", "installed"] {
            use_core(find(Some(bad.to_str().unwrap())).unwrap().unwrap());
            assert!(connect().is_err());
            let good = root.join(replacement);
            let hello = serde_json::json!({"result": {"selected": replacement}});
            std::fs::write(&good, format!("#!/bin/sh\nread hello\necho '{hello}'\n")).unwrap();
            std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o755)).unwrap();
            use_core(good.clone());
            let core = connect().unwrap_or_else(|e| panic!("{replacement}: {e:#}"));
            assert_eq!(path(), good);
            assert_eq!(core.hello["selected"], replacement);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn startup_path_keeps_shell_order_and_falls_back_to_usual_dirs() {
        let usual = [
            PathBuf::from("/home/test/.local/bin"),
            PathBuf::from("/opt/homebrew/bin"),
        ];
        let current = std::env::join_paths(["/usr/bin", "/bin"]).unwrap();
        let login = std::env::join_paths(["/custom/bin", "/opt/homebrew/bin", "/usr/bin"]).unwrap();
        let merged = merged_path(Some(&login), &usual, &current).unwrap();
        assert_eq!(
            std::env::split_paths(&merged).collect::<Vec<_>>(),
            [
                "/custom/bin",
                "/opt/homebrew/bin",
                "/usr/bin",
                "/home/test/.local/bin",
                "/bin"
            ]
            .map(PathBuf::from)
        );
        let fallback = merged_path(None, &usual, &current).unwrap();
        assert_eq!(
            std::env::split_paths(&fallback).collect::<Vec<_>>(),
            [
                "/home/test/.local/bin",
                "/opt/homebrew/bin",
                "/usr/bin",
                "/bin"
            ]
            .map(PathBuf::from)
        );
    }

    #[cfg(unix)]
    #[test]
    fn pinned_core_unpacks_into_its_own_folder_and_links_hc() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("ktrlr-pinned-install-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let release = |version: &str, sha_override: Option<&str>| {
            let stage = root.join(format!("stage-{version}"));
            let part = if cfg!(target_os = "macos") {
                "Herdr Core.app/Contents/MacOS"
            } else {
                "."
            };
            std::fs::create_dir_all(stage.join(part)).unwrap();
            let core = stage.join(part).join("herdr-core");
            std::fs::write(&core, format!("#!/bin/sh\necho hc {version}\n")).unwrap();
            std::fs::set_permissions(&core, std::fs::Permissions::from_mode(0o755)).unwrap();
            let dir = root.join("releases/core").join(version);
            std::fs::create_dir_all(&dir).unwrap();
            let tarball = dir.join("core.tar.gz");
            let top = if cfg!(target_os = "macos") {
                "Herdr Core.app"
            } else {
                "herdr-core"
            };
            assert!(
                Command::new("tar")
                    .arg("-czf")
                    .arg(&tarball)
                    .arg("-C")
                    .arg(&stage)
                    .arg(top)
                    .status()
                    .unwrap()
                    .success()
            );
            let sha = sha_override
                .map(str::to_owned)
                .unwrap_or_else(|| crate::update::sha256(&std::fs::read(&tarball).unwrap()));
            let manifest = serde_json::json!({"version": version, "targets": {release_target(): {"url": format!("file://{}", tarball.display()), "sha256": sha}}});
            std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        };
        let releases = format!("file://{}", root.join("releases").display());
        let home = root.join("ktrlr");

        release("9.9.9", None);
        let hc = install_pinned(&releases, &home, "9.9.9").unwrap();
        assert_eq!(hc, home.join("bin/hc"));
        assert_eq!(version(&hc).as_deref(), Some("hc 9.9.9"));
        assert_eq!(
            version(&home.join("bin/herdr-core")).as_deref(),
            Some("hc 9.9.9")
        );
        assert!(
            std::fs::read_link(&hc)
                .unwrap()
                .starts_with(home.join("core/9.9.9"))
        );

        // An unpacked version needs no download.
        std::fs::remove_dir_all(root.join("releases/core/9.9.9")).unwrap();
        assert_eq!(install_pinned(&releases, &home, "9.9.9").unwrap(), hc);

        release("9.9.8", Some("0000"));
        let err = install_pinned(&releases, &home, "9.9.8").unwrap_err();
        assert!(err.contains("checksum"), "{err}");
        assert!(!home.join("core/9.9.8").exists());
        assert_eq!(
            version(&hc).as_deref(),
            Some("hc 9.9.9"),
            "a failed install keeps the working core"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The pinned release from herdr's release server, installed the way the setup screen does and run. With
    /// KTRLR_CORE_INSTALL_ROOT the install stays there: the Windows CI job runs the real-core tests and the app on it.
    #[test]
    #[ignore = "downloads the pinned herdr-core release"]
    fn the_pinned_core_release_installs_and_runs() {
        let kept = std::env::var_os("KTRLR_CORE_INSTALL_ROOT").map(PathBuf::from);
        let root = kept.clone().unwrap_or_else(|| {
            std::env::temp_dir().join(format!("ktrlr-real-core-{}", std::process::id()))
        });
        let hc = install_pinned(RELEASES, &root, pinned_version()).unwrap();
        let said =
            version(&hc).unwrap_or_else(|| panic!("{} does not answer --version", hc.display()));
        assert!(said.contains(pinned_version()), "{said}");
        if kept.is_none() {
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn pinned_core_unpacks_the_windows_zip_and_copies_hc_and_conpty_into_bin() {
        let root = std::env::temp_dir().join(format!("ktrlr-pinned-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let file_url =
            |path: &Path| format!("file:///{}", path.display().to_string().replace('\\', "/"));
        // The fake core is a text file: this checks the unpack and the copies, the CI smoke step runs the real core.
        let says = |bin: &Path| {
            std::fs::read_to_string(bin)
                .ok()
                .filter(|text| text.starts_with("hc "))
        };
        let release = |version: &str, sha_override: Option<&str>| {
            let stage = root.join(format!("stage-{version}"));
            std::fs::create_dir_all(stage.join("conpty")).unwrap();
            std::fs::write(stage.join("herdr-core.exe"), format!("hc {version}")).unwrap();
            std::fs::write(stage.join("conpty/conpty.dll"), version).unwrap();
            let dir = root.join("releases/core").join(version);
            std::fs::create_dir_all(&dir).unwrap();
            let zip = dir.join("core.zip");
            let tar =
                PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/tar.exe");
            assert!(
                Command::new(tar)
                    .arg("-a")
                    .arg("-cf")
                    .arg(&zip)
                    .arg("-C")
                    .arg(&stage)
                    .args(["herdr-core.exe", "conpty"])
                    .status()
                    .unwrap()
                    .success()
            );
            let sha = sha_override
                .map(str::to_owned)
                .unwrap_or_else(|| crate::update::sha256(&std::fs::read(&zip).unwrap()));
            let manifest = serde_json::json!({"version": version, "targets": {release_target(): {"url": file_url(&zip), "sha256": sha}}});
            std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        };
        let releases = file_url(&root.join("releases"));
        let home = root.join("ktrlr");
        let in_bin = || {
            let mut names: Vec<String> = std::fs::read_dir(home.join("bin"))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };

        release("9.9.9", None);
        let hc = install_pinned_checked(&releases, &home, "9.9.9", says).unwrap();
        assert_eq!(hc, home.join("bin/hc.exe"));
        assert_eq!(says(&hc).as_deref(), Some("hc 9.9.9"));
        assert_eq!(
            says(&home.join("bin/herdr-core.exe")).as_deref(),
            Some("hc 9.9.9")
        );
        assert_eq!(
            std::fs::read_to_string(home.join("bin/conpty/conpty.dll")).unwrap(),
            "9.9.9"
        );
        assert_eq!(in_bin(), ["conpty", "hc.exe", "herdr-core.exe"]);

        release("9.9.10", None);
        assert_eq!(
            install_pinned_checked(&releases, &home, "9.9.10", says).unwrap(),
            hc
        );
        assert_eq!(says(&hc).as_deref(), Some("hc 9.9.10"));
        assert_eq!(
            std::fs::read_to_string(home.join("bin/conpty/conpty.dll")).unwrap(),
            "9.9.10"
        );
        assert_eq!(
            in_bin(),
            ["conpty", "hc.exe", "herdr-core.exe"],
            "an upgrade leaves no staged or moved-aside copies"
        );

        release("9.9.8", Some("0000"));
        let err = install_pinned_checked(&releases, &home, "9.9.8", says).unwrap_err();
        assert!(err.contains("checksum"), "{err}");
        assert!(!home.join("core/9.9.8").exists());
        assert_eq!(
            says(&hc).as_deref(),
            Some("hc 9.9.10"),
            "a failed install keeps the working core"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    // Fakes the binary with a shell script.
    #[cfg(unix)]
    #[test]
    fn only_a_binary_that_says_hc_counts() {
        // Runtime writes can leave a writer fd in a parallel fork, causing ETXTBSY.
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/core-bin");
        assert_eq!(version(&dir.join("hc")), None);
        let real = dir.join("herdr-core");
        assert_eq!(version(&real).as_deref(), Some("hc 0.1.1"));
        assert_eq!(find(Some(real.to_str().unwrap())), Ok(Some(real)));
    }

    /// Folders under a fresh temp root, each holding the named (empty) programs.
    fn bin_dirs(test: &str, dirs: &[(&str, &[&str])]) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("ktrlr-core-path-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (dir, programs) in dirs {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            for program in *programs {
                std::fs::write(
                    root.join(dir)
                        .join(format!("{program}{}", std::env::consts::EXE_SUFFIX)),
                    "",
                )
                .unwrap();
            }
        }
        root
    }

    fn path_of(root: &Path, dirs: &[&str]) -> std::ffi::OsString {
        std::env::join_paths(dirs.iter().map(|d| {
            if d.is_empty() {
                PathBuf::new()
            } else {
                root.join(d)
            }
        }))
        .unwrap()
    }

    fn core_in(root: &Path, dir: &str) -> PathBuf {
        root.join(dir)
            .join(format!("herdr-core{}", std::env::consts::EXE_SUFFIX))
    }

    #[test]
    fn path_stays_when_the_core_is_already_first() {
        let root = bin_dirs(
            "first",
            &[("core", &["herdr-core", "hc"]), ("wrappers", &["sudo"])],
        );
        assert_eq!(
            path_for_core(
                &path_of(&root, &["core", "wrappers"]),
                &core_in(&root, "core"),
                &hc_names()
            ),
            None
        );
    }

    #[test]
    fn path_keeps_nixos_wrappers_ahead_of_the_core() {
        let root = bin_dirs(
            "nixos",
            &[
                ("wrappers", &["sudo"]),
                ("sw", &["herdr-core", "hc", "sudo"]),
            ],
        );
        assert_eq!(
            path_for_core(
                &path_of(&root, &["wrappers", "sw"]),
                &core_in(&root, "sw"),
                &hc_names()
            ),
            None
        );
    }

    #[test]
    fn path_moves_the_core_just_ahead_of_another_hc() {
        let root = bin_dirs(
            "shadow",
            &[
                ("wrappers", &["sudo"]),
                ("wm", &["hc"]),
                ("core", &["herdr-core", "hc"]),
            ],
        );
        let path = path_for_core(
            &path_of(&root, &["wrappers", "wm", "core"]),
            &core_in(&root, "core"),
            &hc_names(),
        );
        assert_eq!(path, Some(path_of(&root, &["wrappers", "core", "wm"])));
    }

    #[test]
    fn windows_counts_every_pathext_hc_and_powershell_scripts() {
        assert_eq!(
            pathext_names(".COM;.EXE;.BAT;.CMD;.PY"),
            ["hc.com", "hc.exe", "hc.bat", "hc.cmd", "hc.py", "hc.ps1"]
        );
        assert_eq!(
            pathext_names(""),
            ["hc.com", "hc.exe", "hc.bat", "hc.cmd", "hc.ps1"]
        );
    }

    #[test]
    fn path_moves_the_core_ahead_of_an_earlier_powershell_script() {
        let root = bin_dirs("ps1", &[("tools", &[]), ("core", &["herdr-core"])]);
        std::fs::write(root.join("tools/hc.ps1"), "").unwrap();
        std::fs::write(root.join("core/hc.exe"), "").unwrap();
        let path = path_for_core(
            &path_of(&root, &["tools", "core"]),
            &core_in(&root, "core"),
            &pathext_names(""),
        );
        assert_eq!(path, Some(path_of(&root, &["core", "tools"])));
    }

    #[cfg(unix)]
    #[test]
    fn path_stays_when_an_earlier_hc_is_the_same_core() {
        let root = bin_dirs("link", &[("core", &["herdr-core"]), ("links", &[])]);
        std::os::unix::fs::symlink(core_in(&root, "core"), root.join("links/hc")).unwrap();
        assert_eq!(
            path_for_core(
                &path_of(&root, &["links", "core"]),
                &core_in(&root, "core"),
                &hc_names()
            ),
            None
        );
    }

    /// cmd may run the linked `hc.exe` while PowerShell runs the other `hc.ps1`.
    #[cfg(unix)]
    #[test]
    fn path_moves_the_core_ahead_of_a_link_folder_with_another_hc() {
        let root = bin_dirs("mixed", &[("core", &["herdr-core"]), ("links", &[])]);
        std::os::unix::fs::symlink(core_in(&root, "core"), root.join("links/hc.exe")).unwrap();
        let path = path_of(&root, &["links", "core"]);
        assert_eq!(
            path_for_core(&path, &core_in(&root, "core"), &pathext_names("")),
            None
        );
        std::fs::write(root.join("links/hc.ps1"), "").unwrap();
        assert_eq!(
            path_for_core(&path, &core_in(&root, "core"), &pathext_names("")),
            Some(path_of(&root, &["core", "links"]))
        );
    }

    /// `""` and `tools` are a different folder in each pane, so either may hold another `hc`.
    #[test]
    fn path_moves_the_core_ahead_of_relative_entries_and_keeps_them() {
        let root = bin_dirs(
            "relative",
            &[("wrappers", &["sudo"]), ("core", &["herdr-core", "hc"])],
        );
        let path_with = |dirs: [&Path; 4]| std::env::join_paths(dirs).unwrap();
        let (wrappers, core) = (root.join("wrappers"), root.join("core"));
        let path = path_for_core(
            &path_with([&wrappers, "".as_ref(), "tools".as_ref(), &core]),
            &core_in(&root, "core"),
            &hc_names(),
        );
        assert_eq!(
            path,
            Some(path_with([&wrappers, &core, "".as_ref(), "tools".as_ref()]))
        );
    }

    #[test]
    fn path_gets_a_missing_core_first() {
        let root = bin_dirs(
            "missing",
            &[
                ("wrappers", &["sudo"]),
                ("other", &[]),
                ("core", &["herdr-core", "hc"]),
            ],
        );
        let path = path_for_core(
            &path_of(&root, &["wrappers", "other"]),
            &core_in(&root, "core"),
            &hc_names(),
        );
        assert_eq!(path, Some(path_of(&root, &["core", "wrappers", "other"])));
    }

    #[test]
    fn path_is_just_the_core_when_empty() {
        let root = bin_dirs("empty", &[("core", &["herdr-core", "hc"])]);
        let path = path_for_core(
            std::ffi::OsStr::new(""),
            &core_in(&root, "core"),
            &hc_names(),
        );
        assert_eq!(path, Some(root.join("core").into_os_string()));
    }
}
