//! `share.settings`: the `share` section of this machine's daemon.json. It only stores settings; nothing here starts a
//! share or contacts a network.

use ktrlr_ops::agent::share::{ShareSettings, ShareSettingsOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Map, json};

use crate::config::{self, ShareConfig};
use crate::{Router, lock};

fn out(share: &ShareConfig) -> ShareSettingsOut {
    ShareSettingsOut { machine: LOCAL.to_owned(), enabled: share.enabled, relay: share.relay.clone(), code_server: share.code_server.clone() }
}

/// The section to write: what is set now, with the given fields replaced. A field that is still the default and not given
/// stays out of the file, so a later change of the default reaches it.
fn section(now: &ShareConfig, next: &ShareConfig, given: [bool; 3]) -> serde_json::Value {
    let default = ShareConfig::default();
    let mut section = Map::new();
    if given[0] || now.enabled != default.enabled {
        section.insert("enabled".into(), json!(next.enabled));
    }
    if given[1] || now.relay != default.relay {
        section.insert("relay".into(), json!(next.relay));
    }
    if given[2] || now.code_server != default.code_server {
        section.insert("code_server".into(), json!(next.code_server));
    }
    section.into()
}

pub fn share_handlers(router: &mut Router) {
    router.bind_free::<ShareSettings>(|inner, _, input| {
        let now = lock(&inner.config).share.clone();
        let given = [input.enabled.is_some(), input.relay.is_some(), input.code_server.is_some()];
        if !given.contains(&true) {
            return Ok(out(&now));
        }
        let next = ShareConfig {
            enabled: input.enabled.unwrap_or(now.enabled),
            relay: input.relay.map_or(now.relay.clone(), |r| r.trim().to_owned()),
            code_server: input.code_server.map_or(now.code_server.clone(), |c| c.trim().to_owned()),
        };
        let config = config::write_key(&inner.options.paths.config_home, "share", &section(&now, &next, given), |c| {
            *lock(&inner.config) = c.clone();
        })
        .map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
        Ok(out(&config.share))
    });
}
