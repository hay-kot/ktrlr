//! `<data>/cloud.json`: the server's settings, reloaded while it runs. A good edit applies at once and removes
//! `cloud.error`; a bad one keeps the last good settings and writes why into `cloud.error`.

use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use notify::{RecursiveMode, Watcher};
use serde::Deserialize;
use tokio::sync::{mpsc, watch};
use tracing_subscriber::EnvFilter;

pub const FILE: &str = "cloud.json";
pub const ERROR_FILE: &str = "cloud.error";

/// Editors save in several steps (truncate, write, rename); one load after the burst is enough.
const DEBOUNCE: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// The address the HTTP server listens on. A change moves the server to the new address.
    pub listen: String,
    /// A `tracing` env-filter string.
    pub log: String,
    /// The origin people open the web app on (`https://cloud.example.com`), for the links the server writes.
    /// None until a slice needs links.
    pub public_url: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            listen: "127.0.0.1:8080".into(),
            log: "info".into(),
            public_url: None,
        }
    }
}

impl Config {
    pub fn listen_addr(&self) -> Result<SocketAddr, String> {
        self.listen.parse().map_err(|_| {
            format!(
                "listen {:?} is not an address and port such as 127.0.0.1:8080",
                self.listen
            )
        })
    }

    fn validate(&self) -> Result<(), String> {
        self.listen_addr()?;
        EnvFilter::try_new(&self.log).map_err(|e| format!("log {:?}: {e}", self.log))?;
        if let Some(url) = &self.public_url
            && !(url.starts_with("https://") || url.starts_with("http://"))
        {
            return Err(format!(
                "public_url {url:?} starts with https:// or http://"
            ));
        }
        Ok(())
    }
}

/// Reads and checks the file. A missing file is the defaults.
pub fn load(dir: &Path) -> Result<Config, String> {
    let path = dir.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let config: Config = serde_json::from_str(&text).map_err(|e| format!("{FILE}: {e}"))?;
    config.validate().map_err(|e| format!("{FILE}: {e}"))?;
    Ok(config)
}

/// What a reload hands the server: the settings, and a socket already bound when `listen` changed.
/// Binding inside the reload makes an address that cannot be taken a bad edit, so the server never
/// gives up the address it has for one it cannot get.
#[derive(Debug)]
pub struct Applied {
    pub config: Arc<Config>,
    pub listener: Option<TcpListener>,
}

pub fn bind(addr: SocketAddr) -> Result<TcpListener, String> {
    let listener = TcpListener::bind(addr).map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    Ok(listener)
}

/// Watches `<dir>/cloud.json` and sends each good edit. Dropping the returned watcher ends the watch.
pub struct Reloader {
    dir: PathBuf,
    current: Arc<Config>,
    applied: mpsc::UnboundedSender<Applied>,
    shared: watch::Sender<Arc<Config>>,
}

impl Reloader {
    pub fn new(
        dir: &Path,
        current: Arc<Config>,
        applied: mpsc::UnboundedSender<Applied>,
        shared: watch::Sender<Arc<Config>>,
    ) -> Self {
        Reloader {
            dir: dir.to_path_buf(),
            current,
            applied,
            shared,
        }
    }

    /// Starts the watch and a task that reloads once per burst of edits. The watch covers the folder, because an
    /// editor that saves by renaming a new file over `cloud.json` ends a watch of the old file.
    pub fn start(mut self) -> anyhow::Result<notify::RecommendedWatcher> {
        let (tx, mut rx) = mpsc::unbounded_channel::<()>();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                // Only cloud.json counts: a reload writes cloud.error into the same folder, and reacting to it would loop.
                if let Ok(event) = event
                    && event
                        .paths
                        .iter()
                        .any(|p| p.file_name().is_some_and(|n| n == FILE))
                {
                    let _ = tx.send(());
                }
            })?;
        watcher.watch(&self.dir, RecursiveMode::NonRecursive)?;
        tokio::spawn(async move {
            // An edit between the first load and the live watch produced no event, so read once now.
            self.reload();
            while rx.recv().await.is_some() {
                while tokio::time::timeout(DEBOUNCE, rx.recv())
                    .await
                    .is_ok_and(|e| e.is_some())
                {}
                if !self.reload() {
                    return;
                }
            }
        });
        Ok(watcher)
    }

    /// False when the server is gone.
    fn reload(&mut self) -> bool {
        let error_file = self.dir.join(ERROR_FILE);
        let next = match load(&self.dir) {
            Ok(next) => next,
            Err(reason) => {
                tracing::warn!(%reason, "cloud.json refused; keeping the last good settings");
                write_error(&error_file, &reason);
                return true;
            }
        };
        let listener = if next.listen != self.current.listen {
            match next.listen_addr().and_then(bind) {
                Ok(listener) => Some(listener),
                Err(reason) => {
                    tracing::warn!(%reason, "cloud.json refused; keeping the last good settings");
                    write_error(&error_file, &format!("{FILE}: {reason}"));
                    return true;
                }
            }
        } else {
            None
        };
        clear_error(&error_file);
        if next == *self.current {
            return true;
        }
        tracing::info!("cloud.json applied");
        self.current = Arc::new(next);
        self.shared.send_replace(self.current.clone());
        self.applied
            .send(Applied {
                config: self.current.clone(),
                listener,
            })
            .is_ok()
    }
}

fn write_error(path: &Path, reason: &str) {
    if let Err(e) = std::fs::write(path, format!("{reason}\n")) {
        tracing::warn!(error = %e, path = %path.display(), "cannot write the config error file");
    }
}

fn clear_error(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(error = %e, path = %path.display(), "cannot remove the config error file");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_is_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()).unwrap(), Config::default());
    }

    #[test]
    fn unknown_keys_and_bad_values_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        for (text, says) in [
            (r#"{"listne": "127.0.0.1:1"}"#, "unknown field"),
            (r#"{"listen": "localhost"}"#, "not an address"),
            (r#"{"log": "info,=["}"#, "log"),
            (r#"{"public_url": "cloud.example.com"}"#, "public_url"),
            ("{", "EOF"),
        ] {
            std::fs::write(dir.path().join(FILE), text).unwrap();
            let error = load(dir.path()).unwrap_err();
            assert!(error.contains(says), "{text}: {error}");
        }
    }
}
