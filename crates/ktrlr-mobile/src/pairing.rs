//! The pairing code the desktop shows as a QR and the phone scans: who the hub is, where to reach it, and the host key to pin.
//!
//! The code is a link, `ktrlr://pair#<base64url JSON>`, so the iPhone Camera app can open it in the app. The fragment keeps it out
//! of anything that logs a path or a query. Nothing in it is secret: sshd still wants the phone's key in authorized_keys, and that
//! step stays by hand.
//!
//! Extra addresses (`routes`) carry a label and a host and nothing vendor-specific: the desktop adds one only for an address it
//! detected, such as a Tailscale name, and the phone treats every extra the same way.

use crate::route::{Route, RouteRule};
use base64::Engine as _;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};

pub const PAIRING_LINK_PREFIX: &str = "ktrlr://pair#";

/// The newest payload version this build reads. A field added without breaking older readers keeps the version: unknown keys are
/// ignored.
pub const PAIRING_VERSION: u32 = 1;

const DEFAULT_PORT: u16 = 22;

/// An extra address of the hub, beside its LAN host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct PairingRoute {
    pub label: String,
    pub host: String,
    /// None takes the pairing's port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Pairing {
    /// What the phone calls the hub. Empty shows the host.
    pub name: String,
    pub user: String,
    /// The LAN name or address.
    pub host: String,
    pub port: u16,
    /// OpenSSH `type base64` of the host key to pin, the form `DeviceConfig.pinned_host_key` takes.
    pub host_key: String,
    pub routes: Vec<PairingRoute>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum PairingError {
    #[error("this is not a ktrlr pairing code")]
    NotAPairingCode,
    #[error("the pairing code is unreadable: {reason}")]
    Unreadable { reason: String },
    #[error("this pairing code is from a newer ktrlr (version {version}); update the app to pair with this hub")]
    TooNew { version: u32 },
}

#[derive(Serialize, Deserialize)]
struct Wire {
    v: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    user: String,
    host: String,
    #[serde(default = "default_port")]
    port: u16,
    host_key: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    routes: Vec<PairingRoute>,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

/// The link for `pairing`, ready to put in a QR code.
#[uniffi::export]
pub fn encode_pairing(pairing: Pairing) -> String {
    let wire = Wire { v: PAIRING_VERSION, name: pairing.name, user: pairing.user, host: pairing.host, port: pairing.port, host_key: pairing.host_key, routes: pairing.routes };
    let json = serde_json::to_vec(&wire).expect("a pairing always serializes");
    format!("{PAIRING_LINK_PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
}

/// Reads a scanned or pasted pairing code. Whitespace around it is ignored, so a pasted line with a newline still reads.
#[uniffi::export]
pub fn decode_pairing(code: String) -> Result<Pairing, PairingError> {
    let body = code.trim().strip_prefix(PAIRING_LINK_PREFIX).ok_or(PairingError::NotAPairingCode)?;
    let unreadable = |reason: String| PairingError::Unreadable { reason };
    let bytes = URL_SAFE_NO_PAD.decode(body.trim_end_matches('=')).or_else(|_| URL_SAFE.decode(body)).map_err(|e| unreadable(e.to_string()))?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| unreadable(e.to_string()))?;
    let version = value.get("v").and_then(serde_json::Value::as_u64).ok_or_else(|| unreadable("it has no version".into()))?;
    if version > u64::from(PAIRING_VERSION) {
        return Err(PairingError::TooNew { version: u32::try_from(version).unwrap_or(u32::MAX) });
    }
    let wire: Wire = serde_json::from_value(value).map_err(|e| unreadable(e.to_string()))?;
    let user = wire.user.trim().to_owned();
    let host = wire.host.trim().to_owned();
    if user.is_empty() {
        return Err(unreadable("it names no user".into()));
    }
    if host.is_empty() {
        return Err(unreadable("it names no host".into()));
    }
    if wire.port == 0 || wire.routes.iter().any(|route| route.port == Some(0)) {
        return Err(unreadable("it has port 0".into()));
    }
    let host_key = wire.host_key.trim().to_owned();
    russh::keys::PublicKey::from_openssh(&host_key).map_err(|e| unreadable(format!("its host key does not read: {e}")))?;
    let routes = wire
        .routes
        .into_iter()
        .map(|route| PairingRoute { label: route.label.trim().to_owned(), host: route.host.trim().to_owned(), port: route.port })
        .filter(|route| !route.host.is_empty() && route.host != host)
        .collect();
    Ok(Pairing { name: wire.name.trim().to_owned(), user, host, port: wire.port, host_key, routes })
}

/// A route with the name the phone shows for it.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct NamedRoute {
    /// Empty for a hub with one address, which needs no name.
    pub name: String,
    pub route: Route,
}

/// The name of the LAN address when the hub has others.
pub const LAN_ROUTE_NAME: &str = "Home network";

/// The device's routes for a pairing, in the order they are tried.
///
/// - One address: used on every network.
/// - With extras and a home Wi-Fi name: the LAN host on that Wi-Fi, the extras everywhere else.
/// - With extras and no name: every route on any network, LAN first. A Wi-Fi rule needs a name to ever match, and the phone cannot
///   read the Wi-Fi name today, so the dial walks them in order with the short timeout instead.
#[uniffi::export]
pub fn routes_from_pairing(pairing: Pairing, home_wifi: Option<String>) -> Vec<NamedRoute> {
    let lan = |rule: RouteRule, name: &str| NamedRoute { name: name.into(), route: Route { host: pairing.host.clone(), port: pairing.port, user: None, rule } };
    if pairing.routes.is_empty() {
        return vec![lan(RouteRule::AnyOtherNetwork, "")];
    }
    let home = home_wifi.map(|name| name.trim().to_owned()).filter(|name| !name.is_empty());
    let first = match home {
        Some(name) => lan(RouteRule::OnWifi { ssids: vec![name] }, LAN_ROUTE_NAME),
        None => lan(RouteRule::AnyOtherNetwork, LAN_ROUTE_NAME),
    };
    let extras = pairing
        .routes
        .iter()
        .map(|extra| NamedRoute { name: extra.label.clone(), route: Route { host: extra.host.clone(), port: extra.port.unwrap_or(pairing.port), user: None, rule: RouteRule::AnyOtherNetwork } });
    std::iter::once(first).chain(extras).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED25519: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";

    fn pairing(routes: Vec<PairingRoute>) -> Pairing {
        Pairing { name: "studio".into(), user: "demo".into(), host: "studio.local".into(), port: 22, host_key: ED25519.into(), routes }
    }

    fn extra(label: &str, host: &str, port: Option<u16>) -> PairingRoute {
        PairingRoute { label: label.into(), host: host.into(), port }
    }

    fn link(json: serde_json::Value) -> String {
        format!("{PAIRING_LINK_PREFIX}{}", URL_SAFE_NO_PAD.encode(json.to_string()))
    }

    #[test]
    fn a_pairing_survives_encode_and_decode() {
        let cases = [
            ("lan only", pairing(vec![])),
            ("with an extra", pairing(vec![extra("Tailscale", "studio.tail1234.ts.net", None)])),
            ("extra on its own port", pairing(vec![extra("Away", "203.0.113.7", Some(2222))])),
            ("no name, other port", Pairing { name: String::new(), port: 2200, ..pairing(vec![]) }),
        ];
        for (what, original) in cases {
            let code = encode_pairing(original.clone());
            assert!(code.starts_with(PAIRING_LINK_PREFIX), "{what}");
            assert!(!code.contains('='), "{what}: no padding in a link");
            assert_eq!(decode_pairing(code), Ok(original), "{what}");
        }
    }

    /// The desktop app has its own encoder (src/pair_phone.rs in the root workspace, which cannot link this crate). Both are
    /// held to this one file, so a change to the format on either side fails a test.
    #[test]
    fn the_desktop_and_the_phone_agree_on_the_format() {
        let fixture = include_str!("../tests/fixtures/pairing-v1.link").trim();
        let sample = pairing(vec![extra("Tailscale", "studio.tail1234.ts.net", None)]);
        assert_eq!(encode_pairing(sample.clone()), fixture);
        assert_eq!(decode_pairing(fixture.into()), Ok(sample));
    }

    #[test]
    fn the_code_stays_small_enough_for_an_easy_scan() {
        let code = encode_pairing(pairing(vec![extra("Tailscale", "studio.tail1234.ts.net", None)]));
        // A version 15 QR at medium error correction holds 412 bytes.
        assert!(code.len() < 400, "{} bytes", code.len());
    }

    #[test]
    fn decoding_accepts_what_people_paste() {
        let code = encode_pairing(pairing(vec![]));
        let padded = {
            let body = code.strip_prefix(PAIRING_LINK_PREFIX).unwrap();
            format!("{PAIRING_LINK_PREFIX}{body}{}", "=".repeat((4 - body.len() % 4) % 4))
        };
        for (what, text) in [("trailing newline", format!("{code}\n")), ("spaces", format!("  {code} ")), ("padded base64", padded)] {
            assert_eq!(decode_pairing(text), Ok(pairing(vec![])), "{what}");
        }
    }

    #[test]
    fn decoding_fills_defaults_and_ignores_unknown_fields() {
        let code = link(serde_json::json!({"v": 1, "user": "demo", "host": "studio.local", "host_key": ED25519, "pair": {"later": true}}));
        let read = decode_pairing(code).unwrap();
        assert_eq!((read.port, read.name.as_str(), read.routes.len()), (22, "", 0));
    }

    #[test]
    fn decoding_drops_an_extra_that_repeats_the_lan_host_or_is_empty() {
        let code = link(serde_json::json!({"v": 1, "user": "demo", "host": "studio.local", "host_key": ED25519,
            "routes": [{"label": "Same", "host": "studio.local"}, {"label": "Blank", "host": " "}, {"label": " Tailscale ", "host": "100.64.0.1"}]}));
        assert_eq!(decode_pairing(code).unwrap().routes, [extra("Tailscale", "100.64.0.1", None)]);
    }

    #[test]
    fn codes_that_do_not_read() {
        let base = || serde_json::json!({"v": 1, "user": "demo", "host": "studio.local", "host_key": ED25519});
        let with = |key: &str, value: serde_json::Value| {
            let mut json = base();
            json[key] = value;
            link(json)
        };
        let unreadable = |code: String| matches!(decode_pairing(code), Err(PairingError::Unreadable { .. }));
        assert_eq!(decode_pairing("https://example.com".into()), Err(PairingError::NotAPairingCode));
        assert_eq!(decode_pairing(String::new()), Err(PairingError::NotAPairingCode));
        let cases: [(&str, String); 9] = [
            ("not base64", format!("{PAIRING_LINK_PREFIX}!!!")),
            ("not json", format!("{PAIRING_LINK_PREFIX}{}", URL_SAFE_NO_PAD.encode("hello"))),
            ("no version", link(serde_json::json!({"user": "demo", "host": "h", "host_key": ED25519}))),
            ("no user", with("user", "".into())),
            ("no host", with("host", " ".into())),
            ("port 0", with("port", 0.into())),
            ("extra on port 0", with("routes", serde_json::json!([{"label": "x", "host": "y", "port": 0}]))),
            ("bad host key", with("host_key", "ssh-ed25519 nope".into())),
            ("no host key", link(serde_json::json!({"v": 1, "user": "demo", "host": "h"}))),
        ];
        for (what, code) in cases {
            assert!(unreadable(code), "{what}");
        }
    }

    #[test]
    fn a_newer_version_asks_for_an_update() {
        assert_eq!(decode_pairing(link(serde_json::json!({"v": 2, "user": "demo"}))), Err(PairingError::TooNew { version: 2 }));
    }

    fn summary(routes: &[NamedRoute]) -> Vec<(String, String, u16, RouteRule)> {
        routes.iter().map(|r| (r.name.clone(), r.route.host.clone(), r.route.port, r.route.rule.clone())).collect()
    }

    #[test]
    fn routes_for_each_kind_of_pairing() {
        let any = RouteRule::AnyOtherNetwork;
        let s = |name: &str, host: &str, port: u16, rule: &RouteRule| (name.to_owned(), host.to_owned(), port, rule.clone());
        let home = RouteRule::OnWifi { ssids: vec!["Home".into()] };
        let tailscale = || extra("Tailscale", "studio.tail1234.ts.net", None);
        let cases: [(&str, Pairing, Option<&str>, Vec<(String, String, u16, RouteRule)>); 6] = [
            ("lan only", pairing(vec![]), None, vec![s("", "studio.local", 22, &any)]),
            ("lan only ignores a wifi name", pairing(vec![]), Some("Home"), vec![s("", "studio.local", 22, &any)]),
            ("extra with a wifi name", pairing(vec![tailscale()]), Some("Home"), vec![s(LAN_ROUTE_NAME, "studio.local", 22, &home), s("Tailscale", "studio.tail1234.ts.net", 22, &any)]),
            ("extra, no wifi name", pairing(vec![tailscale()]), None, vec![s(LAN_ROUTE_NAME, "studio.local", 22, &any), s("Tailscale", "studio.tail1234.ts.net", 22, &any)]),
            ("blank wifi name is none", pairing(vec![tailscale()]), Some("  "), vec![s(LAN_ROUTE_NAME, "studio.local", 22, &any), s("Tailscale", "studio.tail1234.ts.net", 22, &any)]),
            (
                "extra keeps its own port",
                Pairing { port: 2200, ..pairing(vec![extra("Away", "203.0.113.7", Some(2222))]) },
                Some(" Home "),
                vec![s(LAN_ROUTE_NAME, "studio.local", 2200, &home), s("Away", "203.0.113.7", 2222, &any)],
            ),
        ];
        for (what, pairing, wifi, expected) in cases {
            assert_eq!(summary(&routes_from_pairing(pairing, wifi.map(String::from))), expected, "{what}");
        }
    }

    #[test]
    fn paired_routes_dial_lan_first_wherever_the_phone_is() {
        use crate::route::{NetworkKind, choose_route};
        let routes: Vec<Route> = routes_from_pairing(pairing(vec![extra("Tailscale", "t", None)]), None).into_iter().map(|r| r.route).collect();
        for network in [NetworkKind::Wifi { ssid: None }, NetworkKind::Wifi { ssid: Some("Cafe".into()) }, NetworkKind::Cellular] {
            assert_eq!(choose_route(&routes, &network), vec![0, 1], "{network:?}");
        }
        let homed: Vec<Route> = routes_from_pairing(pairing(vec![extra("Tailscale", "t", None)]), Some("Home".into())).into_iter().map(|r| r.route).collect();
        assert_eq!(choose_route(&homed, &NetworkKind::Wifi { ssid: Some("Home".into()) }), vec![0]);
        assert_eq!(choose_route(&homed, &NetworkKind::Cellular), vec![1]);
    }
}
