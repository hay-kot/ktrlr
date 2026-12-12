//! Which address of a device to dial on the network the phone is on.
//!
//! A device has routes in the person's order, each with a rule. [`choose_route`] is pure: it names the routes worth dialling for a
//! network, so a route whose rule does not match is never dialled and a LAN address that is out of reach does not hang the link.
//! [`dial_in_order`] walks that list and stops at the first host that answers.

use crate::ssh::{ConnectOutcome, ConnectStep};
use std::future::Future;

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum RouteRule {
    /// Only on a Wi-Fi network with one of these names.
    OnWifi { ssids: Vec<String> },
    /// On any network that no `OnWifi` rule of the device names, Wi-Fi or not.
    AnyOtherNetwork,
    /// Never picked by the app. The person uses it by hand.
    Never,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Route {
    pub host: String,
    pub port: u16,
    /// The login on this address. None takes the device's.
    pub user: Option<String>,
    pub rule: RouteRule,
}

/// What the phone is connected to. The Wi-Fi name is None when the app cannot read it (no entitlement, no location permission).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum NetworkKind {
    Wifi { ssid: Option<String> },
    Cellular,
    Wired,
    Offline,
}

/// The routes to dial for `network`, as indexes into `routes`, in the order to try. The first is the pick.
///
/// - Offline: none.
/// - Wi-Fi with a known name: the `OnWifi` routes that list it. When none does, the `AnyOtherNetwork` routes.
/// - Wi-Fi with an unknown name: every `OnWifi` and `AnyOtherNetwork` route, since any of them may be the right one. The caller
///   dials them with a short timeout.
/// - Cellular or wired: the `AnyOtherNetwork` routes.
///
/// `Never` routes are in no list.
pub fn choose_route(routes: &[Route], network: &NetworkKind) -> Vec<usize> {
    let select = |wanted: &dyn Fn(&RouteRule) -> bool| -> Vec<usize> { routes.iter().enumerate().filter(|(_, route)| wanted(&route.rule)).map(|(at, _)| at).collect() };
    let other = || select(&|rule| matches!(rule, RouteRule::AnyOtherNetwork));
    match network {
        NetworkKind::Offline => Vec::new(),
        NetworkKind::Cellular | NetworkKind::Wired => other(),
        NetworkKind::Wifi { ssid: None } => select(&|rule| matches!(rule, RouteRule::OnWifi { .. } | RouteRule::AnyOtherNetwork)),
        NetworkKind::Wifi { ssid: Some(name) } => {
            let named = select(&|rule| matches!(rule, RouteRule::OnWifi { ssids } if ssids.contains(name)));
            if named.is_empty() { other() } else { named }
        }
    }
}

/// Dials `order` one route at a time and returns the route that answered with what it gave. `dial(route, short)` gets `short` when
/// more than one route is in the running, so an address that is out of reach costs a few seconds instead of the full timeout.
///
/// Only `Unreachable` moves on to the next route. Any other outcome is an answer from the hub (a changed host key, a refused key,
/// no ktrl) and ends the walk: another route to the same device must not be tried to get round it. When nothing answers the result is
/// an `Unreachable` that names every route's reason.
pub async fn dial_in_order<T, F, Fut>(order: &[usize], mut dial: F) -> (Option<usize>, Result<T, ConnectOutcome>)
where
    F: FnMut(usize, bool) -> Fut,
    Fut: Future<Output = Result<T, ConnectOutcome>>,
{
    let short = order.len() > 1;
    let mut reasons = Vec::new();
    let mut step = ConnectStep::Route;
    for &route in order {
        match dial(route, short).await {
            Ok(value) => return (Some(route), Ok(value)),
            Err(ConnectOutcome::Unreachable { step: failed, message }) => {
                step = failed;
                reasons.push(message);
            }
            Err(answer) => return (Some(route), Err(answer)),
        }
    }
    if reasons.is_empty() {
        return (None, Err(ConnectOutcome::Unreachable { step, message: "none of this device's addresses is set for the network the phone is on".into() }));
    }
    (None, Err(ConnectOutcome::Unreachable { step, message: reasons.join("; ") }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(host: &str, rule: RouteRule) -> Route {
        Route { host: host.into(), port: 22, user: None, rule }
    }

    fn on_wifi(host: &str, ssids: &[&str]) -> Route {
        route(host, RouteRule::OnWifi { ssids: ssids.iter().map(|s| s.to_string()).collect() })
    }

    fn any(host: &str) -> Route {
        route(host, RouteRule::AnyOtherNetwork)
    }

    fn never(host: &str) -> Route {
        route(host, RouteRule::Never)
    }

    fn wifi(name: &str) -> NetworkKind {
        NetworkKind::Wifi { ssid: Some(name.into()) }
    }

    const UNKNOWN: NetworkKind = NetworkKind::Wifi { ssid: None };

    #[test]
    fn choosing_a_route_for_each_network() {
        // Home LAN first, Tailscale for everywhere else, a route kept for hand use.
        let device = [on_wifi("lan", &["Home", "Home 5G"]), any("tailscale"), never("manual")];
        let cases: [(&str, NetworkKind, Vec<usize>); 8] = [
            ("home wifi", wifi("Home"), vec![0]),
            ("home wifi, other band", wifi("Home 5G"), vec![0]),
            ("someone else's wifi", wifi("Cafe"), vec![1]),
            ("a name is exact", wifi("home"), vec![1]),
            ("wifi with no readable name", UNKNOWN, vec![0, 1]),
            ("cellular", NetworkKind::Cellular, vec![1]),
            ("wired", NetworkKind::Wired, vec![1]),
            ("offline", NetworkKind::Offline, vec![]),
        ];
        for (what, network, expected) in cases {
            assert_eq!(choose_route(&device, &network), expected, "{what}");
        }
    }

    #[test]
    fn any_other_network_does_not_match_a_network_another_route_names() {
        // Whatever the order, Tailscale is for the networks the LAN route does not claim.
        let device = [any("tailscale"), on_wifi("lan", &["Home"])];
        assert_eq!(choose_route(&device, &wifi("Home")), vec![1]);
        assert_eq!(choose_route(&device, &wifi("Cafe")), vec![0]);
        assert_eq!(choose_route(&device, &UNKNOWN), vec![0, 1]);
    }

    #[test]
    fn routes_that_match_are_tried_in_the_persons_order() {
        let device = [on_wifi("a", &["Home"]), on_wifi("b", &["Home"]), any("c"), any("d")];
        assert_eq!(choose_route(&device, &wifi("Home")), vec![0, 1]);
        assert_eq!(choose_route(&device, &NetworkKind::Cellular), vec![2, 3]);
    }

    #[test]
    fn a_wifi_only_device_has_no_route_off_wifi() {
        let device = [on_wifi("lan", &["Home"])];
        assert!(choose_route(&device, &NetworkKind::Cellular).is_empty());
        assert!(choose_route(&device, &NetworkKind::Wired).is_empty());
        assert!(choose_route(&device, &wifi("Cafe")).is_empty());
    }

    #[test]
    fn never_auto_routes_and_empty_devices_have_nothing_to_dial() {
        let manual_only = [never("a"), never("b")];
        for network in [wifi("Home"), UNKNOWN, NetworkKind::Cellular, NetworkKind::Wired, NetworkKind::Offline] {
            assert!(choose_route(&manual_only, &network).is_empty(), "{network:?}");
            assert!(choose_route(&[], &network).is_empty(), "{network:?}");
        }
    }

    #[test]
    fn a_wifi_rule_without_names_never_matches() {
        let device = [on_wifi("lan", &[]), any("tailscale")];
        assert_eq!(choose_route(&device, &wifi("Home")), vec![1]);
    }

    fn unreachable(message: &str) -> ConnectOutcome {
        ConnectOutcome::Unreachable { step: ConnectStep::Tcp, message: message.into() }
    }

    #[tokio::test]
    async fn an_unreachable_route_falls_to_the_next_and_the_short_timeout_is_asked_for() {
        let mut dialled = Vec::new();
        let (used, result) = dial_in_order(&[0, 2], |route, short| {
            dialled.push((route, short));
            async move { if route == 0 { Err(unreachable("lan did not answer")) } else { Ok("tailscale") } }
        })
        .await;
        assert_eq!((used, result.unwrap()), (Some(2), "tailscale"));
        assert_eq!(dialled, [(0, true), (2, true)]);
    }

    #[tokio::test]
    async fn a_lone_route_gets_the_full_timeout() {
        let mut dialled = Vec::new();
        let (_, result) = dial_in_order(&[1], |route, short| {
            dialled.push((route, short));
            async { Ok::<_, ConnectOutcome>(()) }
        })
        .await;
        assert!(result.is_ok());
        assert_eq!(dialled, [(1, false)]);
    }

    #[tokio::test]
    async fn an_answer_that_is_not_unreachable_ends_the_walk() {
        let mut dialled = Vec::new();
        let (used, result) = dial_in_order(&[0, 1], |route, _| {
            dialled.push(route);
            async { Err::<(), _>(ConnectOutcome::KeyRefused { public_key_line: "k".into() }) }
        })
        .await;
        assert_eq!(used, Some(0));
        assert!(matches!(result, Err(ConnectOutcome::KeyRefused { .. })));
        assert_eq!(dialled, [0], "the second route is not asked to get round a refusal");
    }

    #[tokio::test]
    async fn when_nothing_answers_every_reason_is_kept() {
        let (used, result) = dial_in_order(&[0, 1], |route, _| async move { Err::<(), _>(unreachable(&format!("route {route} down"))) }).await;
        assert_eq!(used, None);
        let Err(ConnectOutcome::Unreachable { message, .. }) = result else { panic!() };
        assert_eq!(message, "route 0 down; route 1 down");
    }

    #[tokio::test]
    async fn no_route_to_dial_is_unreachable_without_a_dial() {
        let (used, result) = dial_in_order::<(), _, _>(&[], |_, _| async { panic!("nothing to dial") }).await;
        assert_eq!(used, None);
        assert!(matches!(result, Err(ConnectOutcome::Unreachable { step: ConnectStep::Route, .. })));
    }
}
