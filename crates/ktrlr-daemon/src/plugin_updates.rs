//! Update checks for installed plugins: whether `plugin.update` would fetch something newer, asked of each plugin's source on this
//! machine. The finds live in memory, on the plugin rows, so a list never waits on a source. The daemon checks a minute after it
//! starts and every 6 hours; `plugin.check_updates` checks now.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ::plugins::fetch::{self, Location};
use ktrlr_ops::agent::plugin_installs::{CheckFailure, CheckUpdatesIn, CheckUpdatesOut, PluginCheckUpdates, UpdateRow};
use ktrlr_ops::agent::plugins::AvailableUpdate;
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};

use crate::plugin_db::Install;
use crate::repeats::KeyedRepeats;
use crate::{Inner, Router, lock};

/// Long enough after a start that the daemon's own startup work is done; a source that is slow then does not hold anything up.
const FIRST_CHECK: Duration = Duration::from_secs(60);
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Makes checks run one after the other, so the last to finish is the newest.
static CHECKING: Mutex<()> = Mutex::new(());

/// What a check found newer for one copy, with what that copy was then. An install or update since then makes a new copy, and the
/// find no longer says anything about it.
#[derive(Debug, Clone)]
pub(crate) struct Checked {
    commit: Option<String>,
    version: Option<String>,
    digest: String,
    update: AvailableUpdate,
}

impl Checked {
    /// The find, when `install` is still the copy it was made for.
    pub(crate) fn about(&self, install: &Install) -> Option<AvailableUpdate> {
        (self.commit == install.commit && self.version == install.version && self.digest == install.digest).then(|| self.update.clone())
    }
}

pub fn handlers(router: &mut Router) {
    router.bind_free::<PluginCheckUpdates>(|inner, _, input| check_op(inner, &input));
}

fn check_op(inner: &Arc<Inner>, input: &CheckUpdatesIn) -> Result<CheckUpdatesOut, RpcError> {
    if input.machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {:?}", input.machine)).hint("the hub forwards a plugin op to its machine"));
    }
    Ok(check(inner))
}

/// Starts the thread that checks a minute after the start and every 6 hours after that.
pub(crate) fn start(inner: &Arc<Inner>) {
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("plugin-updates".into()).spawn(move || {
        std::thread::sleep(FIRST_CHECK);
        let mut repeats = KeyedRepeats::default();
        loop {
            let Some(inner) = reach.upgrade() else { return };
            let out = check(&inner);
            let recovered: Vec<String> = repeats.failing().filter(|plugin| !out.failed.iter().any(|f| &f.plugin == *plugin)).cloned().collect();
            for plugin in recovered {
                repeats.succeeded(&plugin);
                tracing::info!(%plugin, "the plugin's source answers the update check again");
            }
            for failed in out.failed {
                if repeats.failed(&failed.plugin) {
                    tracing::info!(plugin = %failed.plugin, error = %failed.error, "cannot check the plugin's source for updates");
                } else {
                    tracing::debug!(plugin = %failed.plugin, error = %failed.error, "still cannot check the plugin's source for updates");
                }
            }
            drop(inner);
            std::thread::sleep(EVERY);
        }
    });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start the plugin update check thread");
    }
}

/// Checks every installed plugin's source at once, each bounded by git's own limits, and puts the finds on the rows.
pub(crate) fn check(inner: &Inner) -> CheckUpdatesOut {
    let _one = lock(&CHECKING);
    let installs = crate::plugins::installs(inner);
    let home = std::env::home_dir().unwrap_or_default();
    let answers: Vec<(Install, Result<Option<AvailableUpdate>, String>)> = std::thread::scope(|scope| {
        let running: Vec<_> = installs
            .into_iter()
            .map(|install| {
                scope.spawn(|| {
                    let found = newer(&install, &home);
                    (install, found)
                })
            })
            .collect();
        running.into_iter().filter_map(|handle| handle.join().ok()).collect()
    });
    let mut out = CheckUpdatesOut { machine: LOCAL.to_owned(), checked: Vec::new(), available: Vec::new(), failed: Vec::new() };
    let mut finds = BTreeMap::new();
    for (install, answer) in answers {
        out.checked.push(install.id.clone());
        match answer {
            Ok(Some(update)) => {
                out.available.push(UpdateRow { plugin: install.id.clone(), update: update.clone() });
                finds.insert(install.id.clone(), Checked { commit: install.commit, version: install.version, digest: install.digest, update });
            }
            Ok(None) => {}
            Err(error) => out.failed.push(failure(install, &error)),
        }
    }
    out.checked.sort();
    out.available.sort_by(|a, b| a.plugin.cmp(&b.plugin));
    out.failed.sort_by(|a, b| a.plugin.cmp(&b.plugin));
    crate::plugins::set_updates(inner, finds);
    out
}

/// The failure names the source by its key: it goes to daemon.log and to the caller, and a git URL can carry credentials.
fn failure(install: Install, error: &str) -> CheckFailure {
    CheckFailure { error: crate::plugin_installs::redact_source(error, &install.source, &install.source_key), plugin: install.id }
}

/// What `plugin.update` with no version would fetch that differs from the copy, as `plugin_installs::update` picks it: the newest
/// tag for a pinned plugin, the default branch for one that follows it. A plugin pinned to a ref has nothing to compare.
fn newer(install: &Install, home: &Path) -> Result<Option<AvailableUpdate>, String> {
    if install.want.starts_with("ref:") {
        return Ok(None);
    }
    let location = fetch::locate(&install.source, home)?;
    if install.pinned {
        let newest = fetch::versions(&location, &install.plugin)?.pop();
        return Ok(newest.filter(|newest| install.version.as_deref().is_none_or(|have| fetch::is_newer(newest, have))).map(|version| AvailableUpdate { version: Some(version), commit: None }));
    }
    match &location {
        Location::Git(_) => Ok(fetch::head_commit(&location)?.filter(|head| install.commit.as_deref() != Some(head.as_str())).map(|commit| AvailableUpdate { version: None, commit: Some(commit) })),
        // A folder source is read as it is, so its content is what an update would copy.
        Location::Folder(dir) => {
            let digest = fetch::tree_digest(&dir.join(&install.folder)).map_err(|e| format!("cannot read {}: {e}", dir.join(&install.folder).display()))?;
            Ok((digest != install.digest).then_some(AvailableUpdate { version: None, commit: None }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_check_names_the_source_by_its_key_and_not_with_its_credentials() {
        let source = "https://me:tok3n@127.0.0.1:9/hay-kot/plugins.git";
        let error = fetch::head_commit(&Location::Git(source.into())).unwrap_err();
        assert!(error.contains("tok3n"), "git's error quotes the source as given: {error}");
        let install = Install {
            id: "graveyard".into(),
            source: source.into(),
            source_key: "127.0.0.1:9/hay-kot/plugins".into(),
            collection: "hay-kot".into(),
            plugin: "graveyard".into(),
            folder: "graveyard".into(),
            want: "default".into(),
            version: None,
            git_ref: None,
            commit: None,
            pinned: false,
            digest: String::new(),
            path: String::new(),
            description: String::new(),
            entry: "{}".into(),
            installed_at: 0,
            updated_at: 0,
        };
        let failed = failure(install, &error);
        assert_eq!(failed.plugin, "graveyard");
        assert!(!failed.error.contains("tok3n") && failed.error.contains("127.0.0.1:9/hay-kot/plugins"), "{}", failed.error);
    }
}
