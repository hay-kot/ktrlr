//! `share.settings`: whether this machine hosts shared conversations, and the two servers a share pairs through.

use clap::Args;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::machines::LOCAL;
use crate::invalid;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "share";

pub const DEFAULT_RELAY: &str = "https://relay.ktrlr.app";
/// Ktrlr Cloud's `/codes`. Sharing needs a Cloud server but no account. The host is a provisional assumption until the
/// Cloud server is stood up there.
pub const DEFAULT_CODE_SERVER: &str = "wss://cloud.ktrlr.app/codes";

/// The scheme and host name of `url`, or why it has none. A user part is refused: it would hide the real host from the
/// loopback check, so `http://127.0.0.1:80@evil.com` would go to evil.com.
pub fn scheme_and_host(url: &str) -> Result<(&str, &str), String> {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://").ok_or_else(|| format!("{url:?} has no scheme"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.contains('@') {
        return Err(format!("{url:?} has a user part before the host: give the server's address alone"));
    }
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map_or(host, |(name, _)| name),
    };
    if name.is_empty() {
        return Err(format!("{url:?} has no host"));
    }
    Ok((scheme, name))
}

/// Whether `host` (as `scheme_and_host` answers it) is this computer.
pub fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn check_url(url: &str, secure: &str, plain: &str, what: &str) -> Result<(), String> {
    let (scheme, host) = scheme_and_host(url)?;
    let url = url.trim();
    if scheme == secure || (scheme == plain && is_loopback_host(host)) {
        Ok(())
    } else if scheme == plain {
        Err(format!("{url:?} is plain {plain}: use {secure}, so a pairing is not sent in the clear ({plain} is for localhost only)"))
    } else {
        Err(format!("{url:?} is not a {what} address: it starts {secure}://"))
    }
}

/// Why `url` cannot be the relay, or Ok: https, or http for a loopback host.
pub fn check_relay_url(url: &str) -> Result<(), String> {
    check_url(url, "https", "http", "relay")
}

/// Why `url` cannot be the code server, or Ok: wss, or ws for a loopback host.
pub fn check_code_server_url(url: &str) -> Result<(), String> {
    check_url(url, "wss", "ws", "code server")
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareSettingsIn {
    /// The machine whose daemon.json to read or change. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// Allow this machine to host shared conversations. Unset: keep what is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub enabled: Option<bool>,
    /// The relay address: https, or http for localhost. Unset: keep what is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub relay: Option<String>,
    /// The code server address: wss, or ws for localhost. Unset: keep what is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub code_server: Option<String>,
}

impl Validate for ShareSettingsIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(invalid("give the machine's name"));
        }
        if let Some(relay) = &self.relay {
            check_relay_url(relay).map_err(|e| invalid(format!("relay: {e}")))?;
        }
        if let Some(code_server) = &self.code_server {
            check_code_server_url(code_server).map_err(|e| invalid(format!("code_server: {e}")))?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareSettingsOut {
    pub machine: String,
    /// Whether this machine may host shared conversations.
    pub enabled: bool,
    pub relay: String,
    pub code_server: String,
}

pub struct ShareSettings;

impl Op for ShareSettings {
    const SPEC: Spec = Spec {
        name: "share.settings",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Show or change a machine's session sharing settings",
        guidance: "With no setting given, only read share from that machine's daemon.json. With one or more given, write just those and keep the rest. \
                   Sharing is off by default: enabled gates hosting this machine's conversations, and joining someone else's share needs no opt-in. \
                   Turning it off ends every hosted share. relay and code_server change the next pairing; live links keep theirs.",
    };
    type In = ShareSettingsIn;
    type Out = ShareSettingsOut;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_is_https_or_loopback_http() {
        for good in ["https://relay.example.com", "https://relay.example.com:8443/x", "http://localhost:3340", "http://127.0.0.1:3340", "http://[::1]:3340"] {
            assert!(check_relay_url(good).is_ok(), "{good}");
        }
        for bad in ["http://relay.example.com", "http://127.0.0.1:80@evil.com", "https://me:pw@relay.example.com", "wss://relay.example.com", "ftp://x", "relay.example.com", "https://"] {
            assert!(check_relay_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn code_server_is_wss_or_loopback_ws() {
        for good in ["wss://relay.example.com/codes", "ws://127.0.0.1:3341/codes", "ws://localhost:1/codes", "ws://[::1]:3341"] {
            assert!(check_code_server_url(good).is_ok(), "{good}");
        }
        for bad in ["ws://relay.example.com/codes", "ws://127.0.0.1:80@evil.com/codes", "wss://me@relay.example.com", "https://relay.example.com", "ftp://x", "relay.example.com"] {
            assert!(check_code_server_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_defaults_pass_their_own_checks() {
        assert!(check_relay_url(DEFAULT_RELAY).is_ok());
        assert!(check_code_server_url(DEFAULT_CODE_SERVER).is_ok());
    }
}
