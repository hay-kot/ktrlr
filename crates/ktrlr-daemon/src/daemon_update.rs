//! `daemon.update`: puts the newest ktrl of a release channel on this machine, for a daemon no Ktrlr app owns. The app
//! updates the daemon it owns, and a hub's `machine.update` updates a machine that has none.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::update::{DaemonUpdate, DaemonUpdateIn, DaemonUpdateOut, UpdateChannel, UpdateStatus};
use ktrlr_proto::{ErrorKind, Owner, RpcError};
use serde_json::json;

use crate::machines::catalog::capture_command;
use crate::machines::install::{Asset, Manifest, own_platform};
use crate::session_token::sha256_hex;
use crate::{Inner, Router, config, lock};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const RUN_CHECK_SECS: u64 = 30;

pub fn daemon_update_handlers(router: &mut Router) {
    router.bind_free::<DaemonUpdate>(|inner, _, input| update(inner, input));
}

fn update(inner: &Arc<Inner>, input: DaemonUpdateIn) -> Result<DaemonUpdateOut, RpcError> {
    if inner.machines.owner.owner().0 == Owner::App {
        return Err(RpcError::new(ErrorKind::Conflict, "this machine's Ktrlr app owns its daemon and updates it (Settings > Updates)"));
    }
    let channel = chosen_channel(inner, input.channel)?;
    let manifest_url = format!("{}/download/channels/{}.json", inner.options.releases.base(), channel.as_str());
    let manifest = inner.options.releases.fetch(&manifest_url).map_err(|e| unavailable(format!("cannot read the {} channel: {e}", channel.as_str())))?;
    let manifest: Manifest = serde_json::from_slice(&manifest).map_err(|e| unavailable(format!("{manifest_url} is not a channel manifest: {e}")))?;
    let available = manifest.version.clone().ok_or_else(|| unavailable(format!("{manifest_url} names no version")))?;
    let report = |status, path: Option<&Path>, linked: Option<&Path>, note: String| DaemonUpdateOut {
        machine: LOCAL.to_owned(),
        channel,
        current: VERSION.to_owned(),
        available: Some(available.clone()),
        status,
        path: path.map(|p| p.to_string_lossy().into_owned()),
        linked: linked.map(|p| p.to_string_lossy().into_owned()),
        note,
    };

    match ktrlr_proto::version::order(&available, VERSION) {
        None => return Err(unavailable(format!("cannot compare the {} channel's version {available:?} with {VERSION}", channel.as_str()))),
        Some(Ordering::Equal) => return Ok(report(UpdateStatus::UpToDate, None, None, format!("ktrl {VERSION} is the newest on the {} channel", channel.as_str()))),
        Some(Ordering::Less) => {
            return Ok(report(UpdateStatus::Ahead, None, None, format!("this ktrl {VERSION} is newer than the {} channel's {available}; nothing changed", channel.as_str())));
        }
        Some(Ordering::Greater) => {}
    }

    let platform = own_platform().ok_or_else(|| unavailable("ktrl has no build for this platform"))?;
    let asset = manifest.ktrl.get(platform).ok_or_else(|| unavailable(format!("ktrl {available} has no build for {platform}")))?;
    let installed = install(inner, &available, asset)?;
    let (linked, note) = link(&inner.options.local_bin, &installed);
    let note = match linked {
        Some(_) => format!("ktrl {available} is installed; the next ktrl call restarts the daemon on it"),
        None => format!("ktrl {available} is installed at {}; {note}; the next ktrl call from there restarts the daemon on it", installed.display()),
    };
    Ok(report(UpdateStatus::Updated, Some(&installed), linked.as_deref(), note))
}

/// The channel this call uses. A channel the call names is written to `daemon.json` first, so the next call follows it too.
fn chosen_channel(inner: &Arc<Inner>, asked: Option<UpdateChannel>) -> Result<UpdateChannel, RpcError> {
    let configured = lock(&inner.config).updates.channel;
    let Some(asked) = asked.filter(|c| *c != configured) else { return Ok(configured) };
    let value = json!({ "channel": asked.as_str() });
    config::write_key(&inner.options.paths.config_home, "updates", &value, |applied| *lock(&inner.config) = applied.clone())
        .map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
    Ok(asked)
}

/// Downloads `asset` to `<data home>/bin/ktrl-<version>`. The file appears there only after its sha256 matches and it runs as `version`.
fn install(inner: &Arc<Inner>, version: &str, asset: &Asset) -> Result<PathBuf, RpcError> {
    let bytes = inner.options.releases.fetch(&asset.url).map_err(|e| unavailable(format!("cannot download ktrl {version}: {e}")))?;
    if sha256_hex(&bytes) != asset.sha256.to_ascii_lowercase() {
        return Err(unavailable(format!("{} does not match its sha256 in the channel manifest; nothing was installed", asset.url)));
    }
    let bin = inner.options.paths.data_home.join("bin");
    let target = bin.join(format!("ktrl-{version}"));
    let part = bin.join(format!("ktrl-{version}.part-{:016x}", getrandom::u64().unwrap_or_else(|_| u64::from(std::process::id()))));
    std::fs::create_dir_all(&bin).map_err(|e| unavailable(format!("cannot create {}: {e}", bin.display())))?;
    let placed = write_executable(&part, &bytes)
        .and_then(|()| check_runs(&part, version))
        .and_then(|()| std::fs::rename(&part, &target).map_err(|e| format!("cannot move ktrl into {}: {e}", target.display())));
    if let Err(reason) = placed {
        let _ = std::fs::remove_file(&part);
        return Err(unavailable(format!("{reason}; nothing was installed")));
    }
    Ok(target)
}

fn write_executable(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("cannot make {} executable: {e}", path.display()))?;
    }
    Ok(())
}

fn check_runs(path: &Path, version: &str) -> Result<(), String> {
    let mut command = Command::new(path);
    command.arg("--version");
    let output = capture_command(command, None, Duration::from_secs(RUN_CHECK_SECS)).map_err(|e| format!("the download did not run: {e}"))?;
    let printed = String::from_utf8_lossy(&output.stdout);
    if output.code != 0 || !printed.contains(version) {
        return Err(format!("the download did not run as {version}: {:?} {:?}", printed.trim(), String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(())
}

/// Points `<bin dir>/ktrl` at `target` when it is a link or missing. A regular file there is the person's own, so it stays. Answers the link
/// it set, and what to tell the person when it set none.
fn link(bin_dir: &Path, target: &Path) -> (Option<PathBuf>, String) {
    let path = bin_dir.join("ktrl");
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if !meta.is_symlink() => (None, format!("{} is a regular file and stays as it is: run the new ktrl by its path", path.display())),
        Ok(_) => repoint(&path, target),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => repoint(&path, target),
        Err(e) => (None, format!("cannot read {}: {e}", path.display())),
    }
}

fn repoint(link: &Path, target: &Path) -> (Option<PathBuf>, String) {
    match replace_symlink(link, target) {
        Ok(()) => (Some(link.to_owned()), String::new()),
        Err(e) => (None, format!("cannot link {} to it: {e}", link.display())),
    }
}

/// A temporary link renamed over `link`, so `link` never goes missing while it moves.
#[cfg(unix)]
fn replace_symlink(link: &Path, target: &Path) -> std::io::Result<()> {
    if let Some(dir) = link.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = link.with_file_name(format!(".ktrl.link-{:016x}", getrandom::u64().unwrap_or_else(|_| u64::from(std::process::id()))));
    std::os::unix::fs::symlink(target, &temp)?;
    std::fs::rename(&temp, link).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

#[cfg(not(unix))]
fn replace_symlink(_link: &Path, _target: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("this platform has no symlink to repoint"))
}

fn unavailable(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, message)
}
