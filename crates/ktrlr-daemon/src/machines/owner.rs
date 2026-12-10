//! Whether an installed ktrlr app owns this daemon, and its release channel (release channels, doc section 7). The app
//! names its channel in `hello`; the daemon keeps it in its data home, because the app is often not running when a hub
//! connects. Only a newer hello from an app changes it: a build from source or `ktrl` names no channel and leaves it.
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ktrlr_proto::Owner;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct AppOwner {
    pub channel: String,
    /// The app version that last said so.
    pub app_version: String,
}

pub(crate) struct OwnerRecord {
    path: PathBuf,
    app: Mutex<Option<AppOwner>>,
}

impl OwnerRecord {
    pub(crate) fn open(data_home: &Path) -> Self {
        let path = data_home.join("app-owner.json");
        let app = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
        OwnerRecord { path, app: Mutex::new(app) }
    }

    pub(crate) fn owner(&self) -> (Owner, Option<String>) {
        match &*self.app.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(app) => (Owner::App, Some(app.channel.clone())),
            None => (Owner::Ktrl, None),
        }
    }

    /// An app's hello: `client` is `ktrlr <version>` and `channel` what it named. Anything else changes nothing.
    pub(crate) fn hello(&self, client: Option<&str>, channel: Option<&str>) {
        let (Some(app_version), Some(channel)) = (client.and_then(|c| c.strip_prefix(ktrlr_proto::APP_CLIENT)), channel.filter(|c| ktrlr_proto::CHANNELS.contains(c))) else {
            return;
        };
        let next = AppOwner { channel: channel.to_owned(), app_version: app_version.to_owned() };
        let mut app = self.app.lock().unwrap_or_else(|e| e.into_inner());
        if app.as_ref() == Some(&next) {
            return;
        }
        // A failed write keeps the new owner for this run; the next app hello writes it again.
        if let Err(e) = serde_json::to_vec_pretty(&next).map_err(std::io::Error::other).and_then(|bytes| write_atomic(&self.path, &bytes)) {
            tracing::warn!("app owner record: {e}");
        }
        *app = Some(next);
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temp = path.with_extension("json.new");
    std::fs::write(&temp, bytes)?;
    std::fs::rename(temp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_installed_apps_hello_makes_the_daemon_its_own_and_survives_a_restart() {
        let home = std::env::temp_dir().join(format!("ktrlr-owner-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&home).unwrap();
        let record = OwnerRecord::open(&home);
        assert_eq!(record.owner(), (Owner::Ktrl, None));
        for (client, channel) in [(Some("ktrl 0.1.211"), Some("stable")), (Some("ktrlr 0.1.211"), None), (Some("ktrlr 0.1.211"), Some("beta")), (None, Some("dev"))] {
            record.hello(client, channel);
            assert_eq!(record.owner(), (Owner::Ktrl, None), "{client:?} {channel:?} is no app naming a channel");
        }
        record.hello(Some("ktrlr 0.1.211"), Some("stable"));
        assert_eq!(record.owner(), (Owner::App, Some("stable".into())));
        record.hello(Some("ktrlr 0.1.212"), None);
        assert_eq!(OwnerRecord::open(&home).owner(), (Owner::App, Some("stable".into())), "a source build or ktrl leaves it, and a restart reads it");
        record.hello(Some("ktrlr 0.1.212"), Some("dev"));
        assert_eq!(OwnerRecord::open(&home).owner(), (Owner::App, Some("dev".into())));
        std::fs::remove_dir_all(home).unwrap();
    }
}
