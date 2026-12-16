//! `daemon.paths`: where this machine's daemon keeps and finds things. Each machine answers for itself, so every path is one on this machine.

use std::path::Path;
use std::sync::Arc;

use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::paths::{DaemonPaths, DaemonPathsOut, PathGroup, PathKind, PathRow};

use crate::{Inner, Router};

pub fn daemon_paths_handlers(router: &mut Router) {
    router.bind_free::<DaemonPaths>(|inner, _, _| Ok(report(inner)));
}

/// The databases the daemon opens in its data home, in the order `Daemon::open` opens them. `ktrlr.db` (tasks) comes from `Paths::database`.
const DATABASES: &[&str] = &["sessions.db", "runs.db", "kv.db", "reviews.db", "memories.db", "inbox.db", "op_ids.db", "drive-index.db", "cloud.db"];

/// Files the app and the daemon read from the config home. `keys.json` is the app's one keys file on every platform.
const CONFIG_FILES: &[&str] = &["settings.json", "daemon.json", "features.json", "keys.json", "actions.yml", "AGENTS.local.md"];
const CONFIG_FOLDERS: &[&str] = &["mods", "themes", crate::inbox::DIR, "layouts"];

fn report(inner: &Arc<Inner>) -> DaemonPathsOut {
    let paths = &inner.options.paths;
    let group = |id: &str, title: &str, rows: Vec<PathRow>| PathGroup { id: id.to_owned(), title: title.to_owned(), rows };

    let mut binaries = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        binaries.push(row("ktrl", &exe, PathKind::Binary).versioned(env!("CARGO_PKG_VERSION")));
    }
    binaries.push(row("herdr-core (hc)", &crate::terminals::pinned_hc(), PathKind::Binary));

    let mut config_rows = vec![row("Config folder", &paths.config_home, PathKind::Folder)];
    config_rows.extend(CONFIG_FILES.iter().map(|name| row(name, &paths.config_home.join(name), PathKind::File)));
    config_rows.extend(CONFIG_FOLDERS.iter().map(|name| row(&format!("{name}/"), &paths.config_home.join(name), PathKind::Folder)));

    let mut data = vec![row("Data folder", &paths.data_home, PathKind::Folder), row("ktrlr.db (tasks)", &paths.database(), PathKind::Database)];
    data.extend(DATABASES.iter().map(|name| row(name, &paths.data_home.join(name), PathKind::Database)));

    let runtime = vec![row("Socket", &paths.socket, PathKind::Socket), row("Run folder", &paths.run_dir, PathKind::Folder), row("daemon.log", &paths.log(), PathKind::File)];

    let drive_root = crate::drive::root_path(inner);
    let drive = PathRow { watch: Some(crate::drive::watch_state(inner, &drive_root)), ..row("Drive", &drive_root, PathKind::Folder) };
    let roots = vec![drive, row("Checkouts", &inner.repos_dir, PathKind::Folder)];

    DaemonPathsOut {
        machine: LOCAL.to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        home: std::env::home_dir().filter(|home| home.is_absolute()).map(|home| home.to_string_lossy().into_owned()),
        groups: vec![
            group("binaries", "Binaries", binaries),
            group("config", "Config", config_rows),
            group("data", "Data", data),
            group("runtime", "Runtime", runtime),
            group("roots", "Roots", roots),
        ],
    }
}

trait Versioned {
    fn versioned(self, version: &str) -> Self;
}

impl Versioned for PathRow {
    fn versioned(mut self, version: &str) -> Self {
        self.version = Some(version.to_owned());
        self
    }
}

/// A file or database reports its size; a folder, binary or socket does not.
fn row(label: &str, path: &Path, kind: PathKind) -> PathRow {
    let metadata = std::fs::metadata(path).ok();
    let size = metadata.as_ref().filter(|m| m.is_file() && matches!(kind, PathKind::File | PathKind::Database)).map(|m| m.len());
    PathRow { label: label.to_owned(), path: path.to_string_lossy().into_owned(), kind, exists: metadata.is_some(), size, version: None, watch: None }
}
