//! A device with several routes against in-process russh servers: the route follows the network, an address that is out of reach
//! does not hold the others up, a route that does not fit is never dialled, and every route checks the device's one host key.

mod support;
use support::scripted_daemon::ScriptedDaemon;
use support::ssh_server::{self, Running, Spec};

use ktrlr_mobile::hub::{Hub, HubListener, HubOptions, LinkState};
use ktrlr_mobile::model::Snapshot;
use ktrlr_mobile::route::{NetworkKind, Route, RouteRule};
use ktrlr_mobile::signer::{KeySigner, SoftwareSigner};
use ktrlr_mobile::ssh::{ConnectOutcome, ConnectStep, SshLinks, SshTarget};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

const DEVICE_HOST_SEED: u8 = 7;
const OTHER_HOST_SEED: u8 = 9;
/// Generous: the tests wait on outcomes, and a hang is the failure they look for.
const PATIENCE: Duration = Duration::from_secs(20);

struct Rig {
    signer: Arc<SoftwareSigner>,
}

impl Rig {
    fn new() -> Rig {
        Rig { signer: Arc::new(SoftwareSigner::generate().0) }
    }

    async fn server(&self, host_seed: u8) -> Running {
        let device_key = ktrlr_mobile::signer::public_key(self.signer.as_ref(), "").unwrap();
        let spec = Spec { host_key: ssh_server::host_key(host_seed), authorized: vec![device_key], authorized_file: None, kex: None, exec: Arc::new(ScriptedDaemon) };
        ssh_server::start(spec, "127.0.0.1:0").await
    }

    fn links(&self, routes: Vec<Route>, pinned: Option<String>) -> Arc<SshLinks> {
        let target = SshTarget { host: String::new(), port: 0, user: "can".into(), pinned, key_comment: "ktrlr-ios test".into() };
        Arc::new(SshLinks::with_routes(target, routes, self.signer.clone() as Arc<dyn KeySigner>).with_dial_timeout(Duration::from_millis(300)))
    }
}

fn pinned() -> Option<String> {
    Some(ssh_server::openssh(&ssh_server::host_key(DEVICE_HOST_SEED)))
}

fn route(port: u16, rule: RouteRule) -> Route {
    Route { host: "127.0.0.1".into(), port, user: None, rule }
}

fn on_wifi(port: u16, ssid: &str) -> Route {
    route(port, RouteRule::OnWifi { ssids: vec![ssid.into()] })
}

fn wifi(ssid: &str) -> NetworkKind {
    NetworkKind::Wifi { ssid: Some(ssid.into()) }
}

/// An address that takes the TCP connection and never says anything, as an unreachable LAN host does. Nothing accepts, so a dial
/// shows up as a connection waiting in the backlog.
struct Silent {
    listener: TcpListener,
}

impl Silent {
    fn new() -> Silent {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        Silent { listener }
    }

    fn port(&self) -> u16 {
        self.listener.local_addr().unwrap().port()
    }

    fn was_dialled(&self) -> bool {
        self.listener.accept().is_ok()
    }
}

async fn connected(links: &Arc<SshLinks>) -> ConnectOutcome {
    tokio::time::timeout(PATIENCE, ktrlr_mobile::ssh::connect(links)).await.expect("connect did not hang")
}

#[tokio::test]
async fn a_route_that_never_answers_falls_to_the_next_within_the_short_timeout() {
    let rig = Rig::new();
    let lan = Silent::new();
    let tailscale = rig.server(DEVICE_HOST_SEED).await;
    let links = rig.links(vec![on_wifi(lan.port(), "Home"), route(tailscale.addr.port(), RouteRule::AnyOtherNetwork)], pinned());

    // The name is unknown, so both may fit; the LAN address is silent and is given up on after the dial timeout (300 ms here, 3 s in the app).
    let outcome = connected(&links).await;
    assert!(matches!(outcome, ConnectOutcome::Connected { .. }), "{outcome:?}");
    assert_eq!(links.route_in_use(), Some(1));
    assert!(lan.was_dialled(), "the LAN address was tried first");
    links.disconnect().await;
    assert_eq!(links.route_in_use(), None);
}

#[tokio::test]
async fn a_route_that_does_not_fit_the_network_is_never_dialled() {
    let rig = Rig::new();
    let lan = Silent::new();
    let tailscale = rig.server(DEVICE_HOST_SEED).await;
    let links = rig.links(vec![on_wifi(lan.port(), "Home"), route(tailscale.addr.port(), RouteRule::AnyOtherNetwork)], pinned());

    for network in [wifi("Cafe"), NetworkKind::Cellular] {
        links.set_network(network.clone()).await;
        let outcome = connected(&links).await;
        assert!(matches!(outcome, ConnectOutcome::Connected { .. }), "{network:?}: {outcome:?}");
        assert_eq!(links.route_in_use(), Some(1), "{network:?}");
        assert!(!lan.was_dialled(), "{network:?}: the Wi-Fi rule does not match, so the LAN address is left alone");
    }
    links.disconnect().await;
}

#[tokio::test]
async fn on_the_named_wifi_only_the_lan_address_is_dialled() {
    let rig = Rig::new();
    let lan = rig.server(DEVICE_HOST_SEED).await;
    let tailscale = Silent::new();
    let links = rig.links(vec![on_wifi(lan.addr.port(), "Home"), route(tailscale.port(), RouteRule::AnyOtherNetwork)], pinned());
    links.set_network(wifi("Home")).await;
    let outcome = connected(&links).await;
    assert!(matches!(outcome, ConnectOutcome::Connected { .. }), "{outcome:?}");
    assert_eq!(links.route_in_use(), Some(0));
    assert!(!tailscale.was_dialled());
    links.disconnect().await;
}

#[tokio::test]
async fn no_route_for_the_network_is_unreachable_and_dials_nothing() {
    let rig = Rig::new();
    let lan = Silent::new();
    let manual = Silent::new();
    let links = rig.links(vec![on_wifi(lan.port(), "Home"), route(manual.port(), RouteRule::Never)], pinned());
    links.set_network(NetworkKind::Cellular).await;
    let outcome = connected(&links).await;
    assert!(matches!(outcome, ConnectOutcome::Unreachable { step: ConnectStep::Route, .. }), "{outcome:?}");
    assert!(!lan.was_dialled() && !manual.was_dialled());
}

#[tokio::test]
async fn every_route_checks_the_same_pin() {
    let rig = Rig::new();
    let lan = rig.server(DEVICE_HOST_SEED).await;
    let tailscale = rig.server(DEVICE_HOST_SEED).await;
    let imposter = rig.server(OTHER_HOST_SEED).await;
    let routes = vec![on_wifi(lan.addr.port(), "Home"), route(tailscale.addr.port(), RouteRule::AnyOtherNetwork), on_wifi(imposter.addr.port(), "Elsewhere")];

    // First use: the key of whichever route answers is offered for trust, and trusting it covers the others.
    let links = rig.links(routes.clone(), None);
    links.set_network(wifi("Home")).await;
    let ConnectOutcome::HostKeyUnknown { host_key, .. } = connected(&links).await else { panic!("expected the trust offer") };
    links.pin(host_key.openssh);
    for network in [wifi("Home"), NetworkKind::Cellular] {
        links.set_network(network.clone()).await;
        assert!(matches!(connected(&links).await, ConnectOutcome::Connected { .. }), "{network:?}");
    }
    links.disconnect().await;

    // A route that shows another key is a changed key, not a new trust prompt.
    links.set_network(wifi("Elsewhere")).await;
    let outcome = connected(&links).await;
    let ConnectOutcome::HostKeyChanged { pinned: kept, offered } = outcome else { panic!("{outcome:?}") };
    assert_eq!(Some(kept), pinned());
    assert_eq!(offered.openssh, ssh_server::openssh(&ssh_server::host_key(OTHER_HOST_SEED)));
}

#[derive(Debug)]
struct Links(Mutex<mpsc::UnboundedSender<LinkState>>);

impl HubListener for Links {
    fn on_link(&self, link: LinkState) {
        let _ = self.0.lock().unwrap().send(link);
    }

    fn on_snapshot(&self, _snapshot: Snapshot) {}

    fn on_unread(&self) {}
}

#[tokio::test]
async fn a_network_change_moves_a_live_link_to_the_route_that_now_fits() {
    let rig = Rig::new();
    let lan = rig.server(DEVICE_HOST_SEED).await;
    let tailscale = rig.server(DEVICE_HOST_SEED).await;
    let links = rig.links(vec![on_wifi(lan.addr.port(), "Home"), route(tailscale.addr.port(), RouteRule::AnyOtherNetwork)], pinned());
    let (tx, mut heard) = mpsc::unbounded_channel();
    let options = HubOptions { backoff_initial: Duration::ZERO, backoff_max: Duration::ZERO, ..HubOptions::default() };
    let hub = Hub::over_ssh_with(links.clone(), Arc::new(Links(Mutex::new(tx))), None, options);

    hub.set_network(NetworkKind::Cellular).await;
    assert!(matches!(hub.connect().await, ConnectOutcome::Connected { .. }));
    assert_eq!(hub.route_in_use(), Some(1));

    // Home Wi-Fi: Tailscale no longer fits (the LAN route names this network), so the link closes and the hub comes back on the LAN.
    hub.set_network(wifi("Home")).await;
    hub.wake();
    let reconnected = tokio::time::timeout(PATIENCE, async {
        loop {
            let link = heard.recv().await.expect("the hub is gone");
            if matches!(link, LinkState::Connected { .. }) && hub.route_in_use() == Some(0) {
                return;
            }
        }
    })
    .await;
    assert!(reconnected.is_ok(), "the hub did not come back on the LAN route");
    hub.disconnect().await;
}
