//! The iroh endpoint a daemon opens while it hosts or joins a share. It is built from an empty builder: no address
//! lookup and no relay unless the daemon's config names one, so it never contacts n0's servers.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{AfterHandshakeOutcome, Builder, Connection, EndpointHooks, IncomingAddr, NetReportConfig, QuicTransportConfig, VarInt};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, TransportAddr, Watcher};
use noq::crypto::rustls::HandshakeData;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_rustls::rustls::NamedGroup;
use tokio_rustls::rustls::crypto::{CryptoProvider, aws_lc_rs};

use crate::link::{Link, LinkError};

/// The share wire protocol's ALPN. A new major version gets a new one.
pub const ALPN: &[u8] = b"ktrlr/share/1";

/// What a peer that is not on the allow list hears when the handshake ends.
const NOT_INVITED: u32 = 403;

/// What a peer hears when the handshake did not use the post-quantum hybrid.
const NOT_HYBRID: u32 = 426;

/// How long an incoming connection gets to finish its handshake and open its stream. A real peer needs one round trip
/// for the first and one frame for the second.
const HANDSHAKE_WAIT: Duration = Duration::from_secs(3);

/// Handshakes in flight at once. Anyone who learns the endpoint's address can start one, so they are capped.
const MAX_PENDING_HANDSHAKES: usize = 16;

/// Handshakes in flight from one source, so one peer cannot fill every slot above.
const MAX_PENDING_PER_SOURCE: usize = 4;

/// Open connections per endpoint id. An allowed peer needs one; a few cover a redial that overlaps the old link's end.
const MAX_LINKS_PER_PEER: usize = 4;

/// What a peer hears when it holds more connections than its share.
const TOO_MANY: u32 = 429;

/// What a peer may send on one connection before this side reads it: the largest frame and the start of the next.
const RECEIVE_WINDOW: u32 = 2 << 20;

/// Direct addresses of a peer that a dial tries. A real host has a few interfaces.
const MAX_DIRECT_ADDRS: usize = 8;

/// Relays of a peer that a dial tries. An endpoint has one relay (`EndpointConfig`), so a real host names one.
const MAX_RELAYS: usize = 1;

/// Accepted links waiting for `accept`.
const ACCEPTED_QUEUE: usize = 8;

/// How long `addr` waits for the relay or the sockets to give the endpoint an address to share.
const ADDR_WAIT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerAddr(pub EndpointAddr);

impl PeerAddr {
    pub fn id(&self) -> EndpointId {
        self.0.id
    }
}

#[derive(Clone, Debug, Default)]
pub struct EndpointConfig {
    relay: Option<RelayUrl>,
    relay_only: bool,
    loopback: bool,
    insecure_relay_tls: bool,
}

impl EndpointConfig {
    /// `relay` carries the traffic when the two machines find no direct path; none means direct paths only.
    pub fn new(relay: Option<RelayUrl>) -> EndpointConfig {
        EndpointConfig { relay, ..EndpointConfig::default() }
    }

    /// No IP sockets: every byte goes through the relay.
    pub fn relay_only(mut self) -> EndpointConfig {
        self.relay_only = true;
        self
    }

    /// Binds 127.0.0.1 only, so a test reaches nothing past this machine.
    pub fn loopback(mut self) -> EndpointConfig {
        self.loopback = true;
        self
    }

    /// Trusts any relay certificate, for iroh's self-signed test relay.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn insecure_relay_tls(mut self) -> EndpointConfig {
        self.insecure_relay_tls = true;
        self
    }
}

/// Counts what each key holds against one limit. A `Slot` gives its place back when it drops.
#[derive(Debug)]
struct Slots<K: Ord + Clone> {
    limit: usize,
    held: Arc<Mutex<BTreeMap<K, usize>>>,
}

impl<K: Ord + Clone> Clone for Slots<K> {
    fn clone(&self) -> Self {
        Slots { limit: self.limit, held: self.held.clone() }
    }
}

#[derive(Debug)]
struct Slot<K: Ord + Clone> {
    key: K,
    held: Arc<Mutex<BTreeMap<K, usize>>>,
}

impl<K: Ord + Clone> Slots<K> {
    fn new(limit: usize) -> Slots<K> {
        Slots { limit, held: Arc::default() }
    }

    fn take(&self, key: K) -> Option<Slot<K>> {
        let mut held = self.held.lock().unwrap();
        let count = held.entry(key.clone()).or_insert(0);
        if *count >= self.limit {
            return None;
        }
        *count += 1;
        Some(Slot { key, held: self.held.clone() })
    }
}

impl<K: Ord + Clone> Drop for Slot<K> {
    fn drop(&mut self) {
        let mut held = self.held.lock().unwrap();
        if let Some(count) = held.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                held.remove(&self.key);
            }
        }
    }
}

/// The endpoint ids that may finish a handshake with this endpoint, in either direction. Ids get here only through a
/// sealed pairing.
#[derive(Debug, Clone, Default)]
struct AllowList(Arc<Mutex<BTreeSet<EndpointId>>>);

impl AllowList {
    fn has(&self, peer: &EndpointId) -> bool {
        self.0.lock().unwrap().contains(peer)
    }

    /// Whether a handshake from `from` may start. A relay says which endpoint it carries, so a stranger's stops here and takes no slot:
    /// ids are free, and a limit per id would not hold one who makes many. A direct address says nothing about who dials.
    fn may_start(&self, from: &IncomingAddr) -> bool {
        match from {
            IncomingAddr::Relay { endpoint_id, .. } => self.has(endpoint_id),
            _ => true,
        }
    }
}

impl EndpointHooks for AllowList {
    async fn after_handshake<'a>(&'a self, conn: &'a Connection) -> AfterHandshakeOutcome {
        if self.has(&conn.remote_id()) { AfterHandshakeOutcome::accept() } else { AfterHandshakeOutcome::Reject { error_code: VarInt::from_u32(NOT_INVITED), reason: b"not invited".to_vec() } }
    }
}

/// Refuses a connection whose key exchange was not the post-quantum hybrid, so a link recorded today stays sealed. The endpoint
/// still offers the classical groups: iroh uses one provider for the link and for the relay's TLS, and someone's own relay may lack the
/// hybrid.
#[derive(Debug)]
struct HybridOnly;

impl EndpointHooks for HybridOnly {
    async fn after_handshake<'a>(&'a self, conn: &'a Connection) -> AfterHandshakeOutcome {
        match key_exchange(conn) {
            Some(NamedGroup::X25519MLKEM768) => AfterHandshakeOutcome::accept(),
            group => {
                tracing::warn!(?group, "refused a share connection without the post-quantum key exchange");
                AfterHandshakeOutcome::Reject { error_code: VarInt::from_u32(NOT_HYBRID), reason: b"X25519MLKEM768 required".to_vec() }
            }
        }
    }
}

/// The hybrid first, by name: the order in rustls's default, and which provider iroh's default is, depend on Cargo features, and a test
/// build has more of those than a release.
fn hybrid_first() -> Arc<CryptoProvider> {
    let mut provider = aws_lc_rs::default_provider();
    provider.kx_groups.retain(|group| group.name() != NamedGroup::X25519MLKEM768);
    provider.kx_groups.insert(0, aws_lc_rs::kx_group::X25519MLKEM768);
    Arc::new(provider)
}

fn key_exchange(conn: &Connection) -> Option<NamedGroup> {
    conn.handshake_data()?.downcast::<HandshakeData>().ok()?.negotiated_key_exchange_group
}

pub struct ShareEndpoint {
    endpoint: Endpoint,
    allowed: AllowList,
    has_relay: bool,
    direct: bool,
    /// Whether this endpoint's own setup is local (a loopback bind or a local relay), so a peer's local addresses are fair to dial.
    local: bool,
    accepted: tokio::sync::Mutex<mpsc::Receiver<Link>>,
    acceptor: tokio::task::JoinHandle<()>,
}

/// A link is one two-way stream and no datagrams. QUIC lets a peer open a hundred streams of each kind by default and send datagrams, and
/// what nobody reads stays in this process's memory.
fn one_stream() -> QuicTransportConfig {
    let window = VarInt::from_u32(RECEIVE_WINDOW);
    QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(VarInt::from_u32(1))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .stream_receive_window(window)
        .receive_window(window)
        .datagram_receive_buffer_size(None)
        .build()
}

fn builder(config: &EndpointConfig, allowed: AllowList) -> Result<Builder, LinkError> {
    // iroh looks for a captive portal with a plain http request to the relay's host, which tells the network which relay this is.
    let mut net_report = NetReportConfig::default();
    net_report.captive_portal_check = false;
    let mut builder = Builder::empty().crypto_provider(hybrid_first()).alpns(vec![ALPN.to_vec()]).transport_config(one_stream()).net_report_config(net_report).hooks(allowed).hooks(HybridOnly);
    if let Some(relay) = &config.relay {
        builder = builder.relay_mode(RelayMode::Custom(RelayMap::from(relay.clone())));
    }
    if config.relay_only || config.loopback {
        builder = builder.clear_ip_transports();
    }
    if config.loopback && !config.relay_only {
        builder = builder.bind_addr("127.0.0.1:0").map_err(|e| LinkError::Bind(e.to_string()))?;
    }
    if config.insecure_relay_tls {
        #[cfg(any(test, feature = "test-utils"))]
        {
            builder = builder.ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify());
        }
    }
    Ok(builder)
}

impl ShareEndpoint {
    pub async fn bind(config: &EndpointConfig) -> Result<ShareEndpoint, LinkError> {
        let allowed = AllowList::default();
        let endpoint = builder(config, allowed.clone())?.bind().await.map_err(|e| LinkError::Bind(e.to_string()))?;
        let (tx, rx) = mpsc::channel(ACCEPTED_QUEUE);
        let acceptor = tokio::spawn(accept_loop(endpoint.clone(), allowed.clone(), tx));
        Ok(ShareEndpoint {
            endpoint,
            allowed,
            has_relay: config.relay.is_some(),
            direct: !config.relay_only,
            local: config.loopback || config.relay.as_ref().is_some_and(|relay| !is_public_host(host_of(relay))),
            accepted: tokio::sync::Mutex::new(rx),
            acceptor,
        })
    }

    pub fn id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// The address to hand the peer through the sealed pairing: the relay once connected to it, and the direct
    /// sockets once bound. A relay that does not answer in time leaves the direct addresses, which may still work.
    pub async fn addr(&self) -> Result<PeerAddr, LinkError> {
        let ready = |addr: &EndpointAddr| (!self.has_relay || addr.relay_urls().next().is_some()) && (!self.direct || addr.ip_addrs().next().is_some());
        let mut watcher = self.endpoint.watch_addr();
        let wait = async {
            loop {
                if ready(&watcher.get()) {
                    return;
                }
                if watcher.updated().await.is_err() {
                    return;
                }
            }
        };
        let _ = tokio::time::timeout(ADDR_WAIT, wait).await;
        let addr = self.endpoint.addr();
        if addr.addrs.is_empty() {
            return Err(LinkError::Bind("no address to share: no relay answered and no socket is bound".into()));
        }
        Ok(PeerAddr(addr))
    }

    /// Lets this endpoint id finish a handshake, in either direction. Every other id is refused before its
    /// handshake when it comes over a relay, which names it, and closed as soon as its handshake ends when it comes direct.
    pub fn allow(&self, peer: EndpointId) {
        self.allowed.0.lock().unwrap().insert(peer);
    }

    /// Refuses this id's next handshakes. A connection it already has stays open: close its `Link` too.
    pub fn forget(&self, peer: EndpointId) {
        self.allowed.0.lock().unwrap().remove(&peer);
    }

    /// The next connection from an allowed peer whose stream is open. Each handshake runs on its own, so a slow or
    /// silent dialer holds up nobody else; connections that fail or that the allow list refuses never show here.
    pub async fn accept(&self) -> Result<Link, LinkError> {
        self.accepted.lock().await.recv().await.ok_or_else(|| LinkError::Closed("the endpoint takes no more links".into()))
    }

    /// Dials a peer from a pairing. The peer must have been allowed too.
    pub async fn dial(&self, peer: &PeerAddr) -> Result<Link, LinkError> {
        let addr = dialable(&peer.0, self.local);
        if addr.addrs.is_empty() {
            return Err(LinkError::Connect("the peer's address names no relay or address this endpoint may dial".into()));
        }
        let conn = self.endpoint.connect(addr, ALPN).await.map_err(|e| LinkError::Connect(e.to_string()))?;
        Link::dialed(conn).await
    }

    pub async fn close(self) {
        self.acceptor.abort();
        self.endpoint.close().await;
    }
}

impl Drop for ShareEndpoint {
    fn drop(&mut self) {
        self.acceptor.abort();
    }
}

fn host_of(relay: &RelayUrl) -> &str {
    relay.host_str().unwrap_or("")
}

/// Whether `host` (a URL host: a name, an IPv4 address or a bracketed IPv6 address) is on the public internet. A name with no dot, or
/// under a local suffix, and an address in a private, loopback, link-local or similar range, is not.
fn is_public_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if let Ok(ip) = host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        return is_public_ip(ip);
    }
    let local_suffix = ["localhost", "local", "internal", "lan", "home", "corp"].iter().any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")));
    host.contains('.') && !local_suffix
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped().or_else(|| ip.to_ipv4()) {
            Some(embedded) => is_public_v4(embedded),
            None => is_public_v6(ip),
        },
    }
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let nat64 = s[..6] == [0x64, 0xff9b, 0, 0, 0, 0];
    let six_to_four = s[0] == 0x2002;
    let site_local = s[0] & 0xffc0 == 0xfec0;
    let documentation = s[0] == 0x2001 && s[1] == 0x0db8;
    !(ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || s[0] & 0xfe00 == 0xfc00 || s[0] & 0xffc0 == 0xfe80 || nat64 || six_to_four || site_local || documentation)
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let carrier_grade_nat = ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64;
    let [a, b, c, _] = ip.octets();
    let protocol_assignments = [a, b, c] == [192, 0, 0];
    let benchmarking = a == 198 && b & 0xfe == 18;
    let reserved = a >= 240;
    !(ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || carrier_grade_nat
        || protocol_assignments
        || benchmarking
        || reserved)
}

/// An address that names no single peer: unspecified, multicast or the IPv4 broadcast address.
fn is_not_a_peer_address(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast(),
        IpAddr::V6(ip) => ip.is_unspecified() || ip.is_multicast(),
    }
}

fn is_loopback_or_link_local(addr: &SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.segments()[0] & 0xffc0 == 0xfe80 || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback() || v4.is_link_local()),
    }
}

/// The part of a peer's sealed address that this endpoint dials. The host chose the address, so a hostile one could aim this
/// machine's HTTPS and QUIC at any host. A relay stays only when it is https on a public host; `local` (this endpoint's own relay or bind
/// is local) also keeps an http or local relay and loopback addresses, which tests and local runs need. At most `MAX_RELAYS` relays and
/// `MAX_DIRECT_ADDRS` direct addresses stay, and no custom ones.
pub(crate) fn dialable(addr: &EndpointAddr, local: bool) -> EndpointAddr {
    let relay_ok = |relay: &RelayUrl| local || (relay.scheme() == "https" && is_public_host(host_of(relay)));
    let direct = addr.addrs.iter().filter_map(|a| match a {
        TransportAddr::Ip(ip) if local || !is_loopback_or_link_local(ip) && !is_not_a_peer_address(ip.ip()) => Some(a.clone()),
        _ => None,
    });
    let relays = addr.addrs.iter().filter(|a| matches!(a, TransportAddr::Relay(relay) if relay_ok(relay))).cloned();
    EndpointAddr::from_parts(addr.id, relays.take(MAX_RELAYS).chain(direct.take(MAX_DIRECT_ADDRS)))
}

/// Who a handshake counts against: the address of a direct connection, the endpoint id the relay names for a relayed one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Direct(IpAddr),
    Relayed(EndpointId),
}

fn source_of(from: &IncomingAddr) -> Option<Source> {
    match from {
        IncomingAddr::Ip(addr) => Some(Source::Direct(addr.ip())),
        IncomingAddr::Relay { endpoint_id, .. } => Some(Source::Relayed(*endpoint_id)),
        _ => None,
    }
}

async fn accept_loop(endpoint: Endpoint, allowed: AllowList, accepted: mpsc::Sender<Link>) {
    let pending = Arc::new(AtomicUsize::new(0));
    let pending_per_source = Slots::<Source>::new(MAX_PENDING_PER_SOURCE);
    let links = Slots::<EndpointId>::new(MAX_LINKS_PER_PEER);
    while let Some(incoming) = endpoint.accept().await {
        if !allowed.may_start(&incoming.remote_addr()) {
            tracing::debug!("a relayed share handshake from an endpoint that is not invited: refused");
            incoming.refuse();
            continue;
        }
        if pending.load(Ordering::SeqCst) >= MAX_PENDING_HANDSHAKES {
            tracing::debug!("too many share handshakes at once: one dropped");
            continue;
        }
        let source_slot = match source_of(&incoming.remote_addr()) {
            Some(source) => match pending_per_source.take(source) {
                Some(slot) => Some(slot),
                None => {
                    tracing::debug!("too many share handshakes from one source: one dropped");
                    continue;
                }
            },
            None => None,
        };
        let Ok(accepting) = incoming.accept() else { continue };
        pending.fetch_add(1, Ordering::SeqCst);
        let (pending, accepted, links) = (pending.clone(), accepted.clone(), links.clone());
        tokio::spawn(async move {
            let opened = tokio::time::timeout(HANDSHAKE_WAIT, async {
                let conn = accepting.await.map_err(|e| LinkError::Connect(e.to_string()))?;
                let Some(slot) = links.take(conn.remote_id()) else {
                    conn.close(VarInt::from_u32(TOO_MANY), b"too many connections");
                    return Err(LinkError::Closed("too many connections".into()));
                };
                let link = Link::accepted(conn.clone()).await?;
                Ok((link, conn.weak_handle(), slot))
            })
            .await;
            pending.fetch_sub(1, Ordering::SeqCst);
            drop(source_slot);
            match opened {
                Ok(Ok((link, conn, slot))) => {
                    // The slot lives as long as the connection, so a peer cannot hold more than its share of them. The task holds a
                    // weak handle: a strong one would keep the connection open after the host dropped its link, and the slot with it.
                    tokio::spawn(async move {
                        conn.closed().await;
                        drop(slot);
                    });
                    let _ = accepted.send(link).await;
                }
                Ok(Err(e)) => tracing::debug!(error = ?e, "a share connection failed before its stream opened"),
                Err(_) => tracing::debug!("a share connection did not finish its handshake and open a stream in time"),
            }
        });
    }
}

#[cfg(test)]
mod slot_tests {
    use iroh::endpoint::ConnectionError;
    use tokio_rustls::rustls::ServerConfig;

    use super::*;

    fn addr_with(addrs: impl IntoIterator<Item = TransportAddr>) -> EndpointAddr {
        let id = iroh::SecretKey::from_bytes(&[3; 32]).public();
        EndpointAddr::from_parts(id, addrs)
    }

    fn relay(url: &str) -> TransportAddr {
        TransportAddr::Relay(url.parse().unwrap())
    }

    fn ip(addr: &str) -> TransportAddr {
        TransportAddr::Ip(addr.parse().unwrap())
    }

    #[test]
    fn a_peer_relay_must_be_https_on_a_public_host() {
        for bad in [
            "http://relay.example.com",
            "https://localhost",
            "https://127.0.0.1",
            "https://10.0.0.5",
            "https://192.168.1.2",
            "https://169.254.169.254",
            "https://[::1]",
            "https://[fe80::1]",
            "https://[fd00::1]",
            "https://100.64.0.1",
            "https://intranet",
            "https://printer.local",
            "https://[::ffff:127.0.0.1]",
            "https://[::127.0.0.1]",
            "https://[::10.0.0.1]",
            "https://[64:ff9b::7f00:1]",
            "https://[2002:7f00:1::1]",
            "https://[fec0::1]",
            "https://[2001:db8::1]",
            "https://192.0.0.8",
            "https://198.18.0.1",
            "https://198.19.255.1",
            "https://240.0.0.1",
            "https://255.255.255.254",
        ] {
            assert!(dialable(&addr_with([relay(bad)]), false).addrs.is_empty(), "{bad}");
        }
        for good in ["https://relay.example.com", "https://8.8.8.8:8443", "https://[2606:4700::1111]", "https://198.20.0.1", "https://192.0.1.1"] {
            assert_eq!(dialable(&addr_with([relay(good)]), false).relay_urls().count(), 1, "{good}");
        }
    }

    #[test]
    fn a_local_endpoint_keeps_a_local_relay_and_loopback_addresses() {
        let addr = addr_with([relay("http://127.0.0.1:3340"), ip("127.0.0.1:4000"), ip("169.254.1.1:4000")]);
        assert_eq!(dialable(&addr, true).addrs.len(), 3);
        assert!(dialable(&addr, false).addrs.is_empty());
    }

    #[test]
    fn loopback_and_link_local_direct_addresses_go_but_lan_ones_stay_and_the_count_is_capped() {
        let mut addrs = vec![ip("127.0.0.1:1"), ip("169.254.9.9:1"), ip("[::1]:1"), ip("[fe80::1]:1")];
        addrs.extend((1..=20).map(|n| ip(&format!("192.168.0.{n}:1"))));
        let kept = dialable(&addr_with(addrs), false);
        assert_eq!(kept.ip_addrs().count(), MAX_DIRECT_ADDRS);
        assert!(kept.ip_addrs().all(|a| !is_loopback_or_link_local(a)));
    }

    #[test]
    fn a_dial_tries_one_relay_however_many_the_peer_names() {
        let named = (0..20).map(|n| relay(&format!("https://relay{n}.example.com")));
        let kept = dialable(&addr_with([relay("https://localhost"), ip("192.168.0.2:1")].into_iter().chain(named)), false);
        assert_eq!((kept.relay_urls().count(), kept.ip_addrs().count()), (1, 1));
        assert!(kept.relay_urls().all(|relay| is_public_host(host_of(relay))), "a relay that may not be dialed does not use up the place");
    }

    #[test]
    fn unspecified_multicast_and_broadcast_direct_addresses_go() {
        let addrs = [ip("0.0.0.0:1"), ip("[::]:1"), ip("224.0.0.1:1"), ip("[ff02::1]:1"), ip("255.255.255.255:1"), ip("[::ffff:0.0.0.0]:1"), ip("192.168.0.2:1")];
        let kept = dialable(&addr_with(addrs.clone()), false);
        assert_eq!(kept.ip_addrs().map(|a| a.to_string()).collect::<Vec<_>>(), ["192.168.0.2:1"]);
        assert_eq!(dialable(&addr_with(addrs), true).ip_addrs().count(), 7);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_paired_peer_opens_no_stream_beside_the_one_the_link_uses() {
        let config = EndpointConfig::new(None).loopback();
        let host = ShareEndpoint::bind(&config).await.unwrap();
        let guest = ShareEndpoint::bind(&config).await.unwrap();
        host.allow(guest.id());
        guest.allow(host.id());
        let mut dialed = guest.dial(&host.addr().await.unwrap()).await.unwrap();
        dialed.send(&"hello").await.unwrap();
        let mut accepted = host.accept().await.unwrap();
        assert_eq!(accepted.recv::<String>().await.unwrap(), "hello");

        for (side, link) in [("the guest", &dialed), ("the host", &accepted)] {
            // timing: nothing may open inside this window
            let one_way = tokio::time::timeout(Duration::from_secs(1), link.connection().open_uni()).await;
            assert!(one_way.is_err(), "{side} opened a one-way stream that nobody reads");
        }
        // timing: nothing may open inside this window
        let two_way = tokio::time::timeout(Duration::from_secs(1), dialed.connection().open_bi()).await;
        assert!(two_way.is_err(), "the guest opened a second two-way stream");

        accepted.send(&"still here").await.unwrap();
        assert_eq!(dialed.recv::<String>().await.unwrap(), "still here");
    }

    async fn pair_up(config: impl Fn() -> EndpointConfig) -> (ShareEndpoint, ShareEndpoint, PeerAddr) {
        let host = ShareEndpoint::bind(&config()).await.unwrap();
        let guest = ShareEndpoint::bind(&config()).await.unwrap();
        host.allow(guest.id());
        guest.allow(host.id());
        let addr = host.addr().await.unwrap();
        (host, guest, addr)
    }

    /// The host drops a handshake that takes longer than `HANDSHAKE_WAIT`, which a loaded machine can, so a dropped guest dials again.
    async fn linked(host: &ShareEndpoint, guest: &ShareEndpoint, addr: &PeerAddr) -> (Link, Link) {
        let link = async {
            loop {
                let Ok(mut dialed) = guest.dial(addr).await else { continue };
                if dialed.send(&"hello").await.is_err() {
                    continue;
                }
                tokio::select! {
                    accepted = host.accept() => {
                        let mut accepted = accepted.unwrap();
                        assert_eq!(accepted.recv::<String>().await.unwrap(), "hello");
                        return (dialed, accepted);
                    }
                    _ = dialed.recv::<String>() => {}
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(60), link).await.expect("the two sides got no link")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_cannot_send_datagrams_that_nobody_reads() {
        let (host, guest, addr) = pair_up(|| EndpointConfig::new(None).loopback()).await;
        let (dialed, accepted) = linked(&host, &guest, &addr).await;
        let from_guest = dialed.connection().send_datagram(vec![0u8].into());
        let from_host = accepted.connection().send_datagram(vec![0u8].into());
        assert!(from_guest.is_err() && from_host.is_err(), "guest {from_guest:?}, host {from_host:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_cannot_send_far_ahead_of_what_the_other_side_reads() {
        // Well over the window. Not more, or a window of several times the size would still pass.
        const SENT: usize = 8 << 20;
        let (host, guest, addr) = pair_up(|| EndpointConfig::new(None).loopback()).await;
        let (mut dialed, _accepted) = linked(&host, &guest, &addr).await;
        let body = vec![0u8; SENT];
        // timing: the send may not end inside this window
        let sent = tokio::time::timeout(Duration::from_secs(3), dialed.send_raw_frame(SENT as u32, &body)).await;
        assert!(sent.is_err(), "the host took {SENT} bytes that nobody read");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_address_holds_no_more_unfinished_handshakes_than_its_share() {
        let config = EndpointConfig::new(None).loopback();
        let host = ShareEndpoint::bind(&config).await.unwrap();
        let addr = host.addr().await.unwrap();
        let mut guests = Vec::new();
        for _ in 0..=MAX_PENDING_PER_SOURCE {
            let guest = ShareEndpoint::bind(&config).await.unwrap();
            host.allow(guest.id());
            guest.allow(host.id());
            guests.push(guest);
        }
        // A connection that opens no stream holds its place for `HANDSHAKE_WAIT`. On a loaded machine a round can take longer than that
        // and proves nothing, so it runs again.
        let fifth_is_refused = async {
            loop {
                let started = std::time::Instant::now();
                let mut silent = Vec::new();
                for guest in &guests[..4] {
                    silent.push(guest.endpoint.connect(addr.0.clone(), ALPN).await);
                }
                let fifth = guests[4].endpoint.connect(addr.0.clone(), ALPN).await;
                // timing: the places are held for this long
                if started.elapsed() < HANDSHAKE_WAIT && silent.iter().all(Result::is_ok) {
                    return fifth.is_err();
                }
            }
        };
        let refused = tokio::time::timeout(Duration::from_secs(60), fifth_is_refused).await.expect("four handshakes from one address never all got in");
        assert!(refused, "a fifth unfinished handshake from one address got in");
    }

    async fn uses_the_hybrid_key_exchange(config: impl Fn() -> EndpointConfig) {
        let (host, guest, addr) = pair_up(config).await;
        let (dialed, accepted) = linked(&host, &guest, &addr).await;
        assert_eq!([key_exchange(dialed.connection()), key_exchange(accepted.connection())], [Some(NamedGroup::X25519MLKEM768); 2]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_share_link_uses_the_post_quantum_hybrid_on_a_direct_path_and_through_a_relay() {
        uses_the_hybrid_key_exchange(|| EndpointConfig::new(None).loopback()).await;
        let (_map, url, _server) = iroh::test_utils::run_relay_server().await.unwrap();
        uses_the_hybrid_key_exchange(|| EndpointConfig::new(Some(url.clone())).relay_only().insecure_relay_tls()).await;
    }

    fn classical_only() -> Arc<CryptoProvider> {
        let mut provider = aws_lc_rs::default_provider();
        provider.kx_groups = vec![aws_lc_rs::kx_group::X25519];
        Arc::new(provider)
    }

    /// A peer that speaks the share protocol's ALPN and has no rule of its own about the key exchange.
    async fn peer_with(provider: Arc<CryptoProvider>) -> Endpoint {
        Builder::empty().crypto_provider(provider).alpns(vec![ALPN.to_vec()]).clear_ip_transports().bind_addr("127.0.0.1:0").unwrap().bind().await.unwrap()
    }

    /// Whether the host gives this peer a link, or refuses it for its key exchange. A handshake that the host dropped as too slow says
    /// neither, so the peer dials again.
    async fn gets_a_link(host: &ShareEndpoint, addr: &PeerAddr, peer: &Endpoint) -> bool {
        let answer = async {
            loop {
                let Ok(conn) = peer.connect(addr.0.clone(), ALPN).await else { continue };
                // The refusal can come before the stream opens.
                let mut stream = conn.open_bi().await.ok();
                if let Some((send, _)) = &mut stream {
                    let _ = send.write_all(b"hello").await;
                }
                tokio::select! {
                    link = host.accept() => {
                        link.unwrap();
                        return true;
                    }
                    closed = conn.closed() => {
                        if matches!(&closed, ConnectionError::ApplicationClosed(close) if close.error_code == VarInt::from_u32(NOT_HYBRID)) {
                            return false;
                        }
                    }
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(60), answer).await.expect("the host neither took nor refused the guest")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_guest_without_the_hybrid_key_exchange_gets_no_link() {
        let host = ShareEndpoint::bind(&EndpointConfig::new(None).loopback()).await.unwrap();
        let addr = host.addr().await.unwrap();
        for (provider, gets_in) in [(hybrid_first(), true), (classical_only(), false)] {
            let guest = peer_with(provider).await;
            host.allow(guest.id());
            assert_eq!(gets_a_link(&host, &addr, &guest).await, gets_in);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_guest_gets_no_link_to_a_host_without_the_hybrid_key_exchange() {
        let guest = ShareEndpoint::bind(&EndpointConfig::new(None).loopback()).await.unwrap();
        for (provider, gets_in) in [(hybrid_first(), true), (classical_only(), false)] {
            let host = peer_with(provider).await;
            guest.allow(host.id());
            let addr = PeerAddr(host.addr());
            let accepting = tokio::spawn(async move {
                let conn = host.accept().await.unwrap().await;
                if let Ok(conn) = conn {
                    conn.closed().await;
                }
            });
            match guest.dial(&addr).await {
                Ok(_) => assert!(gets_in, "the guest took a link without the hybrid"),
                Err(error) => assert!(!gets_in && error.to_string().contains("rejected locally"), "{error}"),
            }
            accepting.abort();
        }
    }

    /// The link's rule is not the relay's: a relay behind a web server without the hybrid still carries a share, sealed as always.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_relay_whose_tls_lacks_the_hybrid_still_carries_a_link_that_uses_it() {
        let (_certs, self_signed) = iroh_relay::server::testing::self_signed_tls_certs_and_config();
        let server_config =
            ServerConfig::builder_with_provider(classical_only()).with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_cert_resolver(self_signed.cert_resolver.clone());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url: RelayUrl = format!("https://{}", listener.local_addr().unwrap()).parse().unwrap();
        let mut relay = iroh_relay::server::RelayConfig::new((Ipv4Addr::LOCALHOST, 0));
        relay.tls = Some(iroh_relay::server::TlsConfig::from_https_listener(listener, iroh_relay::server::CertConfig::Manual { server_config }).unwrap());
        let mut config = iroh_relay::server::ServerConfig::default();
        config.relay = Some(relay);
        let _server = iroh_relay::server::Server::spawn(config).await.unwrap();
        uses_the_hybrid_key_exchange(|| EndpointConfig::new(Some(url.clone())).relay_only().insecure_relay_tls()).await;
    }

    async fn carries_large_frames(config: impl Fn() -> EndpointConfig) {
        const FRAMES: usize = 16;
        let (host, guest, addr) = pair_up(config).await;
        let (mut dialed, mut accepted) = linked(&host, &guest, &addr).await;
        let big = "x".repeat(crate::link::MAX_FRAME as usize - 2);
        let send = async {
            for _ in 0..FRAMES {
                accepted.send(&big).await.unwrap();
            }
        };
        let receive = async {
            for _ in 0..FRAMES {
                assert_eq!(dialed.recv::<String>().await.unwrap().len(), big.len());
            }
        };
        tokio::time::timeout(Duration::from_secs(60), async { tokio::join!(send, receive) }).await.expect("large frames stalled");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_largest_frames_cross_a_direct_path_and_a_relay() {
        carries_large_frames(|| EndpointConfig::new(None).loopback()).await;
        let (_map, url, _server) = iroh::test_utils::run_relay_server().await.unwrap();
        carries_large_frames(|| EndpointConfig::new(Some(url.clone())).relay_only().insecure_relay_tls()).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn four_guests_behind_one_relay_join_at_once_and_one_redials() {
        let (_map, url, _server) = iroh::test_utils::run_relay_server().await.unwrap();
        let config = || EndpointConfig::new(Some(url.clone())).relay_only().insecure_relay_tls();
        let host = ShareEndpoint::bind(&config()).await.unwrap();
        let mut guests = Vec::new();
        for _ in 0..4 {
            let guest = ShareEndpoint::bind(&config()).await.unwrap();
            host.allow(guest.id());
            guest.allow(host.id());
            guests.push(guest);
        }
        let addr = host.addr().await.unwrap();
        let join = async |guest: &ShareEndpoint| {
            let mut link = guest.dial(&addr).await.unwrap();
            link.send(&"hello").await.unwrap();
            link
        };
        let all = async {
            let accept = async {
                let mut held = Vec::new();
                for _ in 0..4 {
                    held.push(host.accept().await.unwrap());
                }
                held
            };
            tokio::join!(join(&guests[0]), join(&guests[1]), join(&guests[2]), join(&guests[3]), accept)
        };
        let (first, _second, _third, _fourth, held) = tokio::time::timeout(Duration::from_secs(60), all).await.expect("four guests did not all get in");
        drop((first, held));
        let redials = async {
            let mut back = 0;
            while back < 8 {
                let Ok(mut link) = guests[0].dial(&addr).await else { continue };
                if link.send(&"hello").await.is_err() {
                    continue;
                }
                tokio::select! {
                    accepted = host.accept() => {
                        drop(accepted.unwrap());
                        back += 1;
                    }
                    _ = link.recv::<String>() => {}
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(60), redials).await.expect("the redialing guest was shut out");
    }

    /// Endpoint ids cost nothing, so a limit per id does not stop a stranger with many of them from filling every handshake slot.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_relayed_stranger_is_refused_before_the_handshake_and_an_invited_peer_gets_in_after_a_refusal() {
        let (_map, url, _server) = iroh::test_utils::run_relay_server().await.unwrap();
        let config = EndpointConfig::new(Some(url)).relay_only().insecure_relay_tls();
        let host = ShareEndpoint::bind(&config).await.unwrap();
        let peer = ShareEndpoint::bind(&config).await.unwrap();
        peer.allow(host.id());
        let addr = host.addr().await.unwrap();
        // A dialer's own handshake ends before the host has judged it, so a dial that succeeds got past the door.
        let refused = tokio::time::timeout(Duration::from_secs(60), peer.endpoint.connect(addr.0.clone(), ALPN)).await.expect("the host did not answer the stranger");
        let error = refused.err().expect("a stranger got a handshake").to_string();
        assert!(error.contains("refused"), "{error}");
        host.allow(peer.id());
        linked(&host, &peer, &addr).await;
    }

    #[test]
    fn the_endpoint_sends_no_plain_http_to_look_for_a_captive_portal() {
        let builder = format!("{:?}", builder(&EndpointConfig::new(None).loopback(), AllowList::default()).unwrap());
        assert!(builder.contains("captive_portal_check: false"), "{builder}");
    }

    #[test]
    fn a_relayed_peer_fills_only_its_own_handshake_slots() {
        let relayed = |seed: u8| IncomingAddr::Relay { url: "https://relay.example.com".parse().unwrap(), endpoint_id: iroh::SecretKey::from_bytes(&[seed; 32]).public() };
        let slots = Slots::<Source>::new(MAX_PENDING_PER_SOURCE);
        let take = |seed| slots.take(source_of(&relayed(seed)).expect("a relayed handshake counts against its peer"));
        let held: Vec<_> = (0..MAX_PENDING_PER_SOURCE).map(|_| take(1).unwrap()).collect();
        assert!(take(1).is_none(), "one peer holds {} slots and gets no more", held.len());
        assert!(take(2).is_some(), "another peer still gets in through the same relay");
        assert_eq!(source_of(&IncomingAddr::Ip("192.168.0.2:1".parse().unwrap())), source_of(&IncomingAddr::Ip("192.168.0.2:2".parse().unwrap())), "the port does not make another source");
    }

    #[test]
    fn a_key_holds_no_more_than_the_limit_and_gets_a_place_back_when_a_slot_drops() {
        let slots = Slots::<u8>::new(2);
        let first = slots.take(1).unwrap();
        let _second = slots.take(1).unwrap();
        assert!(slots.take(1).is_none());
        assert!(slots.take(2).is_some(), "another key has its own count");
        drop(first);
        assert!(slots.take(1).is_some());
    }
}
