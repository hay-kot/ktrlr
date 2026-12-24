//! The code server library over a real WebSocket on localhost, driven through the share crate's own client. The accept
//! loop below is the little a host has to do: admit, upgrade by the deadline, run the connection.
//!
//! The clock tests pause tokio's clock after their connections exist, and keep the runtime busy while it is paused
//! (`hold_clock_still`).

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::SinkExt;
use share::mailbox::{Mood, Phase, Side};
use share::{KnockError, Listener, Mailbox, MailboxChannel, MailboxError, Nameplate, RefuseWhy, RoomGuest, RoomHost, WsMailbox};
use share_mailbox::proto::{ClientMsg, ErrorKind, MAX_CONTROL_FRAMES, ServerMsg};
use share_mailbox::{MailboxConfig, MailboxServer, RateKey, RateLimit, Refused, websocket_builder};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout_at;
use tokio_websockets::Message;

/// A paused tokio clock jumps to the next timer whenever the runtime is idle, and a socket that is still connecting or
/// reading looks idle. A task that never waits keeps the runtime busy, so the clock moves only when a test advances it.
struct Busy(JoinHandle<()>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn hold_clock_still() -> Busy {
    tokio::time::pause();
    Busy(tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    }))
}

/// Many requests per address, so that tests that make a lot of connections do not meet the rate limit.
fn roomy() -> MailboxConfig {
    MailboxConfig { rate: RateLimit { burst: 1000, ..RateLimit::default() }, ..MailboxConfig::default() }
}

/// Admits each connection by its peer address, drops it at once when the server refuses, and otherwise upgrades it by
/// the admission's deadline and hands it to the server.
async fn accept_loop(listener: TcpListener, server: MailboxServer) {
    loop {
        let Ok((stream, peer)) = listener.accept().await else { continue };
        let Ok(admission) = server.admit(RateKey::new(peer.ip())) else { continue };
        let server = server.clone();
        tokio::spawn(async move {
            if let Ok(Ok((_request, ws))) = timeout_at(admission.handshake_deadline(), websocket_builder().accept(stream)).await {
                server.run_connection(ws, admission).await;
            }
        });
    }
}

async fn start_server(config: MailboxConfig) -> (SocketAddr, MailboxServer) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = MailboxServer::new(config);
    tokio::spawn(accept_loop(listener, server.clone()));
    (addr, server)
}

async fn start_at(config: MailboxConfig) -> SocketAddr {
    start_server(config).await.0
}

async fn start(config: MailboxConfig) -> WsMailbox {
    WsMailbox::new(format!("ws://{}", start_at(config).await))
}

/// Allocates until the server has room for one more connection: a closed connection frees its place a moment later.
async fn allocate_when_there_is_room(mailbox: &WsMailbox) -> (Nameplate, share::WsChannel) {
    for _ in 0..100_000 {
        match mailbox.allocate().await {
            Ok(allocated) => return allocated,
            Err(_) => tokio::task::yield_now().await,
        }
    }
    panic!("the server never made room");
}

/// A host and a guest channel on the same nameplate.
async fn pair_of_channels(mailbox: &WsMailbox) -> (Nameplate, share::WsChannel, share::WsChannel) {
    let (nameplate, host) = mailbox.allocate().await.unwrap();
    let guest = mailbox.open(nameplate).await.unwrap();
    (nameplate, host, guest)
}

#[tokio::test]
async fn messages_reach_the_other_side_in_order_even_before_it_opens() {
    let mailbox = start(roomy()).await;
    let (nameplate, mut host) = mailbox.allocate().await.unwrap();
    host.send(Phase::Pake, b"first".to_vec()).await.unwrap();
    host.send(Phase::Addr, b"second".to_vec()).await.unwrap();
    let mut guest = mailbox.open(nameplate).await.unwrap();
    guest.send(Phase::Pake, b"reply".to_vec()).await.unwrap();

    let first = guest.recv().await.unwrap();
    let second = guest.recv().await.unwrap();
    assert_eq!((first.side, first.phase, first.body), (Side::Host, Phase::Pake, b"first".to_vec()));
    assert_eq!((second.phase, second.body), (Phase::Addr, b"second".to_vec()));
    let reply = host.recv().await.unwrap();
    assert_eq!((reply.side, reply.body), (Side::Guest, b"reply".to_vec()));
}

#[tokio::test]
async fn a_third_opener_gets_the_answer_for_an_unknown_nameplate() {
    let mailbox = start(roomy()).await;
    let (nameplate, _host, _guest) = pair_of_channels(&mailbox).await;
    assert_eq!(mailbox.open(nameplate).await.err(), Some(MailboxError::Unknown));
}

#[tokio::test]
async fn an_unknown_nameplate_is_unknown() {
    let mailbox = start(roomy()).await;
    assert_eq!(mailbox.open(Nameplate(4242)).await.err(), Some(MailboxError::Unknown));
}

#[tokio::test]
async fn a_nameplate_takes_eight_messages_and_the_ninth_kills_it() {
    let mailbox = start(roomy()).await;
    let (nameplate, mut host, mut guest) = pair_of_channels(&mailbox).await;
    for n in 0..9u8 {
        host.send(Phase::Pake, vec![n]).await.unwrap();
    }
    for n in 0..8u8 {
        assert_eq!(guest.recv().await.unwrap().body, vec![n]);
    }
    assert_eq!(guest.recv().await.err(), Some(MailboxError::Closed));
    assert_eq!(host.recv().await.err(), Some(MailboxError::Closed));
    assert_eq!(mailbox.open(nameplate).await.err(), Some(MailboxError::Unknown));
}

#[tokio::test]
async fn a_body_takes_4096_bytes_and_one_more_kills_the_nameplate() {
    let mailbox = start(roomy()).await;
    let (nameplate, mut host, mut guest) = pair_of_channels(&mailbox).await;
    host.send(Phase::Addr, vec![7; 4096]).await.unwrap();
    host.send(Phase::Addr, vec![7; 4097]).await.unwrap();
    assert_eq!(guest.recv().await.unwrap().body.len(), 4096);
    assert_eq!(guest.recv().await.err(), Some(MailboxError::Closed));
    assert_eq!(host.recv().await.err(), Some(MailboxError::Closed));
    assert_eq!(mailbox.open(nameplate).await.err(), Some(MailboxError::Unknown));
}

#[tokio::test]
async fn a_close_of_any_mood_kills_the_nameplate_for_the_other_side() {
    let mailbox = start(roomy()).await;
    for mood in [Mood::Happy, Mood::Scary, Mood::Lonely] {
        let (nameplate, host, mut guest) = pair_of_channels(&mailbox).await;
        host.close(mood).await.unwrap();
        assert_eq!(guest.recv().await.err(), Some(MailboxError::Closed), "{mood:?}");
        assert_eq!(mailbox.open(nameplate).await.err(), Some(MailboxError::Unknown), "{mood:?}");

        let (_, mut host, guest) = pair_of_channels(&mailbox).await;
        guest.close(mood).await.unwrap();
        assert_eq!(host.recv().await.err(), Some(MailboxError::Closed), "{mood:?}");
    }
}

#[tokio::test]
async fn a_close_does_not_cut_off_what_the_closing_side_sent_before() {
    let mailbox = start(roomy()).await;
    let (_, mut host, mut guest) = pair_of_channels(&mailbox).await;
    host.send(Phase::Addr, b"last words".to_vec()).await.unwrap();
    host.close(Mood::Happy).await.unwrap();
    assert_eq!(guest.recv().await.unwrap().body, b"last words".to_vec());
    assert_eq!(guest.recv().await.err(), Some(MailboxError::Closed));
}

#[tokio::test]
async fn a_dropped_connection_kills_the_nameplate_for_the_other_side() {
    let mailbox = start(roomy()).await;
    let (nameplate, host, mut guest) = pair_of_channels(&mailbox).await;
    drop(host);
    assert_eq!(guest.recv().await.err(), Some(MailboxError::Closed));
    assert_eq!(mailbox.open(nameplate).await.err(), Some(MailboxError::Unknown));
}

#[tokio::test]
async fn a_nameplate_expires_ten_minutes_after_it_was_allocated() {
    let config = roomy();
    assert_eq!(config.plate_ttl, Duration::from_secs(600));
    let ttl = config.plate_ttl;
    let mailbox = start(config).await;
    let (nameplate, mut host, mut guest) = pair_of_channels(&mailbox).await;

    let _busy = hold_clock_still();
    tokio::time::advance(ttl - Duration::from_secs(1)).await;
    guest.send(Phase::Pake, b"still here".to_vec()).await.unwrap();
    assert_eq!(host.recv().await.unwrap().body, b"still here".to_vec());

    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(host.recv().await.err(), Some(MailboxError::Expired));
    assert_eq!(guest.recv().await.err(), Some(MailboxError::Expired));
    assert_eq!(mailbox.open(nameplate).await.err(), Some(MailboxError::Unknown));
}

#[tokio::test]
async fn an_address_that_asks_too_often_is_limited_until_its_bucket_refills() {
    let refill = Duration::from_secs(3600);
    let config = MailboxConfig { rate: RateLimit { burst: 2, refill_every: refill }, ..MailboxConfig::default() };
    let mailbox = start(config).await;
    let (nameplate, _host) = mailbox.allocate().await.unwrap();
    let _guest = mailbox.open(nameplate).await.unwrap();
    assert_eq!(mailbox.allocate().await.err(), Some(MailboxError::RateLimited));
    assert_eq!(mailbox.open(nameplate).await.err(), Some(MailboxError::RateLimited));

    let _busy = hold_clock_still();
    tokio::time::advance(refill).await;
    let allocated = mailbox.allocate().await;
    assert!(allocated.is_ok(), "one token came back: {:?}", allocated.err());
    assert_eq!(mailbox.allocate().await.err(), Some(MailboxError::RateLimited), "only one");
}

#[tokio::test]
async fn a_key_holds_three_live_nameplates_and_gets_one_back_after_a_close() {
    let mailbox = start(roomy()).await;
    assert_eq!(MailboxConfig::default().max_plates_per_key, 3);
    let (_, first) = mailbox.allocate().await.unwrap();
    let (_, _second) = mailbox.allocate().await.unwrap();
    let (_, _third) = mailbox.allocate().await.unwrap();
    assert_eq!(mailbox.allocate().await.err(), Some(MailboxError::RateLimited));

    first.close(Mood::Lonely).await.unwrap();
    assert!(mailbox.allocate().await.is_ok());
}

#[tokio::test]
async fn a_key_over_its_connection_cap_is_closed_at_once_until_one_of_its_connections_ends() {
    let config = MailboxConfig { max_connections_per_key: 2, ..roomy() };
    let mailbox = start(config).await;
    let (nameplate, _host) = mailbox.allocate().await.unwrap();
    let guest = mailbox.open(nameplate).await.unwrap();
    let refused = mailbox.allocate().await.err();
    assert!(matches!(refused, Some(MailboxError::Unreachable(_))), "{refused:?}");

    drop(guest);
    allocate_when_there_is_room(&mailbox).await;
}

#[tokio::test]
async fn the_server_closes_connections_past_its_global_cap() {
    let config = MailboxConfig { max_connections: 2, max_connections_per_key: 100, ..roomy() };
    let mailbox = start(config).await;
    let (nameplate, _host) = mailbox.allocate().await.unwrap();
    let guest = mailbox.open(nameplate).await.unwrap();
    let refused = mailbox.allocate().await.err();
    assert!(matches!(refused, Some(MailboxError::Unreachable(_))), "{refused:?}");

    drop(guest);
    allocate_when_there_is_room(&mailbox).await;
}

/// Returns once the server has admitted every connection made before this call: it admits in order, so a probe that is
/// answered comes after them.
async fn accepted_everything_before(addr: std::net::SocketAddr) {
    let mut probe = TcpStream::connect(addr).await.unwrap();
    upgrade(&mut probe).await;
}

/// The upgrade request of a WebSocket client, up to the end of the server's answer.
async fn upgrade(stream: &mut TcpStream) {
    let request = "GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") {
        answer.push(stream.read_u8().await.unwrap());
    }
}

#[tokio::test]
async fn the_handshake_deadline_runs_from_admission_and_does_not_restart_at_the_upgrade() {
    let config = roomy();
    let limit = config.handshake_timeout;
    assert_eq!(limit, Duration::from_secs(10));
    let addr = start_at(config).await;
    let mut slow = TcpStream::connect(addr).await.unwrap();
    accepted_everything_before(addr).await;

    let _busy = hold_clock_still();
    tokio::time::advance(limit - Duration::from_secs(3)).await;
    upgrade(&mut slow).await;
    tokio::time::advance(Duration::from_secs(4)).await;
    // The server leaves with a close frame (opcode 8) once the deadline from admission has passed, 7 seconds after the upgrade.
    assert_eq!(slow.read_u8().await.unwrap() & 0x0f, 8);
}

#[tokio::test]
async fn a_connection_that_never_upgrades_is_dropped_at_the_deadline() {
    let config = roomy();
    let limit = config.handshake_timeout;
    let addr = start_at(config).await;
    let mut silent = TcpStream::connect(addr).await.unwrap();
    accepted_everything_before(addr).await;

    let _busy = hold_clock_still();
    tokio::time::advance(limit + Duration::from_secs(1)).await;
    let mut rest = Vec::new();
    assert_eq!(silent.read_to_end(&mut rest).await.unwrap(), 0);
}

#[tokio::test]
async fn a_shutdown_ends_every_connection_and_frees_its_nameplate() {
    let (addr, server) = start_server(roomy()).await;
    let mailbox = WsMailbox::new(format!("ws://{addr}"));
    let (nameplate, mut host, mut guest) = pair_of_channels(&mailbox).await;
    server.shutdown();
    assert_eq!(host.recv().await.err(), Some(MailboxError::Closed));
    assert_eq!(guest.recv().await.err(), Some(MailboxError::Closed));
    let after = mailbox.open(nameplate).await.err();
    assert!(after.is_some(), "no connection opens a nameplate after a shutdown: {after:?}");
}

#[test]
fn admission_counts_the_server_and_each_key_and_gives_its_place_back() {
    let config = MailboxConfig { max_connections: 3, max_connections_per_key: 2, ..MailboxConfig::default() };
    let server = MailboxServer::new(config);
    let (a, b) = (RateKey::new("203.0.113.1".parse().unwrap()), RateKey::new("203.0.113.2".parse().unwrap()));
    let first = server.admit(a).unwrap();
    let _second = server.admit(a).unwrap();
    assert_eq!(server.admit(a).err(), Some(Refused::KeyFull));
    let _third = server.admit(b).unwrap();
    assert_eq!(server.admit(b).err(), Some(Refused::ServerFull), "the server is full before b's own cap");
    drop(first);
    assert!(server.admit(b).is_ok());
}

/// A masked client ping without a payload, as raw bytes.
const PING: [u8; 6] = [0x89, 0x80, 0, 0, 0, 0];

/// The client asks for a nameplate first, so only the cap ends the connection and not the handshake deadline.
async fn allocated(addr: SocketAddr) -> TcpStream {
    let mut client = TcpStream::connect(addr).await.unwrap();
    upgrade(&mut client).await;
    let allocate = br#"{"type":"allocate"}"#;
    let mut frame = vec![0x81, 0x80 | allocate.len() as u8, 0, 0, 0, 0];
    frame.extend_from_slice(allocate);
    client.write_all(&frame).await.unwrap();
    let (opcode, answer) = read_frame(&mut client).await;
    assert!(opcode == 1 && answer.starts_with(br#"{"type":"allocated""#), "{answer:?}");
    client
}

/// The next server frame's opcode and payload. The server's frames here are all short.
async fn read_frame(client: &mut TcpStream) -> (u8, Vec<u8>) {
    let opcode = client.read_u8().await.unwrap() & 0x0f;
    let mut payload = vec![0; usize::from(client.read_u8().await.unwrap())];
    client.read_exact(&mut payload).await.unwrap();
    (opcode, payload)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_pings_and_never_reads_is_dropped() {
    let mut client = allocated(start_at(roomy()).await).await;
    let pings = PING.repeat(16 * 1024);
    let mut sent = 0usize;
    while sent < 24 << 20 && client.write_all(&pings).await.is_ok() {
        sent += pings.len();
    }
    assert!(sent < 24 << 20, "the server took {} MiB of pings", sent >> 20);
}

#[tokio::test]
async fn a_few_keepalive_pings_are_answered_and_the_connection_stays() {
    let mut client = allocated(start_at(roomy()).await).await;
    for _ in 0..MAX_CONTROL_FRAMES {
        client.write_all(&PING).await.unwrap();
        assert_eq!(read_frame(&mut client).await.0, 0x0a, "a pong");
    }
    client.write_all(&PING).await.unwrap();
    let mut rest = Vec::new();
    let _ = client.read_to_end(&mut rest).await;
    assert!(rest.len() <= 2, "one ping past the cap ends the connection with at most its pong: {rest:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_leaves_a_server_that_only_pings() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (_, mut ws) = websocket_builder().accept(stream).await.unwrap();
        ws.send(Message::text(r#"{"type":"allocated","nameplate":7}"#)).await.unwrap();
        while ws.send(Message::ping("")).await.is_ok() {}
    });
    let (_, mut channel) = WsMailbox::new(format!("ws://{addr}")).allocate().await.unwrap();
    assert!(matches!(channel.recv().await, Err(MailboxError::Unreachable(_))));
}

const ROOM: &str = "0123456789abcdef0123456789abcdef";
const OTHER_ROOM: &str = "fedcba9876543210fedcba9876543210";
const TTL: Duration = Duration::from_secs(3600);

fn knock_in_background(mailbox: &WsMailbox, room: &'static str) -> JoinHandle<Result<Nameplate, KnockError>> {
    let mailbox = mailbox.clone();
    tokio::spawn(async move { mailbox.knock(room).await })
}

#[tokio::test]
async fn a_room_hands_one_knocker_a_nameplate() {
    let mailbox = start(roomy()).await;
    let mut listener = mailbox.listen(ROOM, None, TTL).await.unwrap();
    let knocker = knock_in_background(&mailbox, ROOM);
    let visit = listener.next_knock().await.unwrap();
    let (nameplate, mut host) = mailbox.allocate().await.unwrap();
    listener.meet(visit, nameplate).await.unwrap();
    assert_eq!(knocker.await.unwrap(), Ok(nameplate));

    let mut guest = mailbox.open(nameplate).await.unwrap();
    guest.send(Phase::Pake, b"hello".to_vec()).await.unwrap();
    assert_eq!(host.recv().await.unwrap().body, b"hello".to_vec());
}

#[tokio::test]
async fn a_refused_knock_tells_the_guest_why() {
    let mailbox = start(roomy()).await;
    let mut listener = mailbox.listen(ROOM, None, TTL).await.unwrap();
    let _busy = hold_clock_still();
    for why in [RefuseWhy::Expired, RefuseWhy::UsedUp, RefuseWhy::Off] {
        let knocker = knock_in_background(&mailbox, ROOM);
        let visit = listener.next_knock().await.unwrap();
        listener.refuse(visit, why).await.unwrap();
        assert_eq!(knocker.await.unwrap(), Err(KnockError::Refused(why)));
        tokio::time::advance(Duration::from_secs(2)).await;
    }
}

#[tokio::test]
async fn a_knock_on_a_room_nobody_holds_finds_no_listener() {
    let mailbox = start(roomy()).await;
    assert_eq!(mailbox.knock(OTHER_ROOM).await, Err(KnockError::NoListener));
}

#[tokio::test]
async fn a_second_knock_within_two_seconds_is_busy() {
    let mailbox = start(roomy()).await;
    let mut listener = mailbox.listen(ROOM, None, TTL).await.unwrap();
    let _busy = hold_clock_still();

    let first = knock_in_background(&mailbox, ROOM);
    let visit = listener.next_knock().await.unwrap();
    assert_eq!(mailbox.knock(ROOM).await, Err(KnockError::Refused(RefuseWhy::Busy)), "one knock in flight");
    listener.refuse(visit, RefuseWhy::Off).await.unwrap();
    assert_eq!(first.await.unwrap(), Err(KnockError::Refused(RefuseWhy::Off)));

    assert_eq!(mailbox.knock(ROOM).await, Err(KnockError::Refused(RefuseWhy::Busy)), "an answered knock still holds the gap");
    tokio::time::advance(Duration::from_millis(1900)).await;
    assert_eq!(mailbox.knock(ROOM).await, Err(KnockError::Refused(RefuseWhy::Busy)));

    tokio::time::advance(Duration::from_millis(100)).await;
    let later = knock_in_background(&mailbox, ROOM);
    let visit = listener.next_knock().await.unwrap();
    assert_eq!(visit, 2);
    listener.meet(visit, Nameplate(5)).await.unwrap();
    assert_eq!(later.await.unwrap(), Ok(Nameplate(5)));
}

#[tokio::test]
async fn a_knock_the_host_never_answers_ends_and_frees_the_room() {
    let mailbox = start(roomy()).await;
    let mut listener = mailbox.listen(ROOM, None, TTL).await.unwrap();
    let _busy = hold_clock_still();
    let silent = knock_in_background(&mailbox, ROOM);
    listener.next_knock().await.unwrap();
    tokio::time::advance(Duration::from_secs(31)).await;
    assert_eq!(silent.await.unwrap(), Err(KnockError::NoListener));

    let next = knock_in_background(&mailbox, ROOM);
    let visit = listener.next_knock().await.unwrap();
    listener.meet(visit, Nameplate(9)).await.unwrap();
    assert_eq!(next.await.unwrap(), Ok(Nameplate(9)));
}

#[tokio::test]
async fn a_dropped_listener_keeps_its_room_for_its_token() {
    let mailbox = start(roomy()).await;
    let first = mailbox.listen(ROOM, None, TTL).await.unwrap();
    let token = first.token().to_owned();
    let _busy = hold_clock_still();

    drop(first);
    // A knock gets its answer only after the server has seen the listener leave, whichever came first.
    assert_eq!(mailbox.knock(ROOM).await, Err(KnockError::NoListener));
    assert_eq!(mailbox.listen(ROOM, None, TTL).await.err(), Some(MailboxError::Unknown), "no token");
    assert_eq!(mailbox.listen(ROOM, Some("not-the-token"), TTL).await.err(), Some(MailboxError::Unknown), "wrong token");

    tokio::time::advance(Duration::from_secs(119)).await;
    let second = mailbox.listen(ROOM, Some(&token), TTL).await.unwrap();
    assert_eq!(second.token(), token, "the same room comes back");
    drop(second);
    tokio::time::advance(Duration::from_secs(3)).await;
    assert_eq!(mailbox.knock(ROOM).await, Err(KnockError::NoListener));

    tokio::time::advance(Duration::from_secs(121)).await;
    let third = mailbox.listen(ROOM, Some(&token), TTL).await.unwrap();
    assert_ne!(third.token(), token, "the server forgot the room, so this is a new one");
}

#[tokio::test]
async fn a_listener_that_leaves_ends_the_knock_in_flight() {
    let mailbox = start(roomy()).await;
    let mut listener = mailbox.listen(ROOM, None, TTL).await.unwrap();
    let knocker = knock_in_background(&mailbox, ROOM);
    listener.next_knock().await.unwrap();
    drop(listener);
    assert_eq!(knocker.await.unwrap(), Err(KnockError::NoListener));
}

#[tokio::test]
async fn the_holder_of_the_token_takes_a_held_room_and_the_old_listener_is_closed() {
    let mailbox = start(roomy()).await;
    let mut old = mailbox.listen(ROOM, None, TTL).await.unwrap();
    assert_eq!(mailbox.listen(ROOM, None, TTL).await.err(), Some(MailboxError::Unknown), "a listener holds it");
    let mut new = mailbox.listen(ROOM, Some(old.token()), TTL).await.unwrap();
    assert_eq!(old.next_knock().await.err(), Some(MailboxError::Closed));

    let knocker = knock_in_background(&mailbox, ROOM);
    let visit = new.next_knock().await.unwrap();
    new.meet(visit, Nameplate(3)).await.unwrap();
    assert_eq!(knocker.await.unwrap(), Ok(Nameplate(3)));
}

#[tokio::test]
async fn a_room_lasts_the_time_its_listener_asked_for() {
    let mailbox = start(roomy()).await;
    let mut listener = mailbox.listen(ROOM, None, Duration::from_secs(60)).await.unwrap();
    let _busy = hold_clock_still();
    tokio::time::advance(Duration::from_secs(59)).await;
    let knocker = knock_in_background(&mailbox, ROOM);
    let visit = listener.next_knock().await.unwrap();
    listener.meet(visit, Nameplate(1)).await.unwrap();
    assert_eq!(knocker.await.unwrap(), Ok(Nameplate(1)));

    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(listener.next_knock().await.err(), Some(MailboxError::Expired));
    assert_eq!(mailbox.knock(ROOM).await, Err(KnockError::NoListener));
}

#[tokio::test]
async fn a_key_holds_three_rooms_and_the_server_the_most_it_is_set_to() {
    let mailbox = start(roomy()).await;
    assert_eq!((MailboxConfig::default().max_rooms_per_key, MailboxConfig::default().max_rooms), (3, 999));
    let room = |n: u32| format!("{n:032x}");
    let mut held = Vec::new();
    for n in 0..3 {
        held.push(mailbox.listen(&room(n), None, TTL).await.unwrap());
    }
    assert_eq!(mailbox.listen(&room(3), None, TTL).await.err(), Some(MailboxError::RateLimited));

    let small = start(MailboxConfig { max_rooms: 2, max_rooms_per_key: 10, ..roomy() }).await;
    let _one = small.listen(&room(0), None, TTL).await.unwrap();
    let _two = small.listen(&room(1), None, TTL).await.unwrap();
    assert_eq!(small.listen(&room(2), None, TTL).await.err(), Some(MailboxError::RateLimited));
}

#[tokio::test]
async fn room_messages_count_against_the_keys_bucket() {
    let refill = Duration::from_secs(3600);
    let mailbox = start(MailboxConfig { rate: RateLimit { burst: 2, refill_every: refill }, ..MailboxConfig::default() }).await;
    let mut listener = mailbox.listen(ROOM, None, TTL).await.unwrap();
    let knocker = knock_in_background(&mailbox, ROOM);
    let visit = listener.next_knock().await.unwrap();
    assert_eq!(mailbox.knock(OTHER_ROOM).await, Err(KnockError::Mailbox(MailboxError::RateLimited)), "listen and knock spent the burst");
    listener.refuse(visit, RefuseWhy::Off).await.unwrap();
    assert_eq!(listener.next_knock().await.err(), Some(MailboxError::RateLimited), "so did a refusal, which ends the listener");
    assert_eq!(knocker.await.unwrap(), Err(KnockError::NoListener));
}

#[tokio::test]
async fn an_old_client_message_set_still_works() {
    let frame = |text: &str| serde_json::from_str::<ClientMsg>(text).unwrap();
    assert_eq!(frame(r#"{"type":"allocate"}"#), ClientMsg::Allocate);
    assert_eq!(frame(r#"{"type":"open","nameplate":7}"#), ClientMsg::Open { nameplate: Nameplate(7) });
    assert_eq!(frame(r#"{"type":"add","phase":"pake","body":"aGk="}"#), ClientMsg::Add { phase: Phase::Pake, body: "aGk=".into() });
    assert_eq!(frame(r#"{"type":"close","mood":"happy"}"#), ClientMsg::Close { mood: Mood::Happy });
    let answer = |text: &str| serde_json::from_str::<ServerMsg>(text).unwrap();
    assert_eq!(answer(r#"{"type":"allocated","nameplate":7}"#), ServerMsg::Allocated { nameplate: Nameplate(7) });
    assert_eq!(answer(r#"{"type":"opened"}"#), ServerMsg::Opened);
    assert_eq!(answer(r#"{"type":"error","error":"rate_limited"}"#), ServerMsg::Error { error: ErrorKind::RateLimited });

    let mailbox = start(roomy()).await;
    let mut listener = mailbox.listen(ROOM, None, TTL).await.unwrap();
    let (nameplate, mut host, mut guest) = pair_of_channels(&mailbox).await;
    host.send(Phase::Pake, b"first".to_vec()).await.unwrap();
    assert_eq!(guest.recv().await.unwrap().body, b"first".to_vec());
    host.close(Mood::Happy).await.unwrap();
    assert_eq!(guest.recv().await.err(), Some(MailboxError::Closed));
    assert_eq!(mailbox.open(nameplate).await.err(), Some(MailboxError::Unknown));
    let knocker = knock_in_background(&mailbox, ROOM);
    assert!(listener.next_knock().await.is_ok(), "a room beside nameplates still answers");
    drop(knocker);
}
