//! `/codes`, the session sharing code server, served by Ktrlr Cloud over real sockets: two sides pair through it with the
//! share crate's own client, it ignores everything about accounts, and its limits count by Cloud's client address.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use futures_util::{SinkExt, StreamExt};
use ktrlr_cloud_server::Server;
use ktrlr_cloud_server::auth::Scope;
use ktrlr_cloud_server::config::FILE;
use share::mailbox::{Mood, Phase};
use share::{Code, EndpointConfig, Mailbox, MailboxChannel, MailboxError, Nameplate, ShareEndpoint, WsMailbox, pairing};
use share_mailbox::proto::{ClientMsg, ErrorKind, ServerMsg};
use share_mailbox::{MailboxConfig, WidenAt};
use test_support::eventually;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_websockets::{ClientBuilder, Message};

const PAIR_DEADLINE: Duration = Duration::from_secs(30);
const TEAM: &str = r#"[{"name": "team", "matches": ["*@example.com"]}]"#;

fn write_config(dir: &Path, extra: &str) {
    let tmp = dir.join("cloud.json.tmp");
    std::fs::write(&tmp, format!(r#"{{"listen": "127.0.0.1:0", "policies": {TEAM}{extra}}}"#)).unwrap();
    std::fs::rename(tmp, dir.join(FILE)).unwrap();
}

async fn start(dir: &Path, extra: &str) -> Server {
    write_config(dir, extra);
    Server::start(dir, None).await.unwrap()
}

/// A server whose `/codes` runs `codes` instead of the defaults.
async fn start_with(dir: &Path, codes: MailboxConfig) -> Server {
    write_config(dir, "");
    Server::start_with(dir, None, codes).await.unwrap()
}

/// Long enough that no test here meets the handshake deadline unless it means to.
const PATIENT: Duration = Duration::from_secs(600);

fn mailbox(server: &Server) -> WsMailbox {
    WsMailbox::new(format!("ws://{}/codes", server.local_addr()))
}

async fn loopback() -> ShareEndpoint {
    ShareEndpoint::bind(&EndpointConfig::new(None).loopback()).await.unwrap()
}

/// Pairs two sides through the server's `/codes`, checks what each learned, and returns the code's nameplate.
async fn pair_through(server: &Server) -> Nameplate {
    let mailbox = mailbox(server);
    let (nameplate, host_channel) = mailbox.allocate().await.unwrap();
    let code = Code::parse(&Code::generate(nameplate).to_string()).unwrap();
    let guest_channel = mailbox.open(code.nameplate).await.unwrap();
    let (host_ep, guest_ep) = (loopback().await, loopback().await);
    let (host_addr, guest_addr) = (host_ep.addr().await.unwrap(), guest_ep.addr().await.unwrap());

    let (host, guest) = tokio::join!(pairing::host(host_channel, &code, &host_addr, PAIR_DEADLINE), pairing::guest(guest_channel, &code, &guest_addr, "Alex Kim", PAIR_DEADLINE));
    let (host, guest) = (host.unwrap(), guest.unwrap());

    assert_eq!(host.check_words, guest.check_words);
    assert_eq!(host.peer_name.as_deref(), Some("Alex Kim"));
    assert_eq!(host.peer.id(), guest_ep.id());
    assert_eq!(guest.peer.id(), host_ep.id());
    assert_eq!(mailbox.open(nameplate).await.err(), Some(MailboxError::Unknown), "a finished pairing frees the nameplate");
    nameplate
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_sides_pair_through_cloud_with_no_account() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    pair_through(&server).await;
    assert_eq!(server.store().account_by_email("alex@example.com").unwrap(), None, "no account was made or asked for");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_sides_pair_with_a_five_digit_code() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_with(dir.path(), MailboxConfig { five_digits_at: WidenAt { live: 0, misses: 0 }, ..MailboxConfig::default() }).await;
    let nameplate = pair_through(&server).await;
    assert!((10_000..=99_999).contains(&nameplate.0), "{nameplate:?}");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_code_fails_both_sides_through_cloud_and_frees_the_nameplate() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let mailbox = mailbox(&server);
    let (nameplate, host_channel) = mailbox.allocate().await.unwrap();
    let code = Code::generate(nameplate);
    let typo = loop {
        let other = Code::generate(nameplate);
        if other != code {
            break other;
        }
    };
    let guest_channel = mailbox.open(nameplate).await.unwrap();
    let (host_ep, guest_ep) = (loopback().await, loopback().await);
    let (host_addr, guest_addr) = (host_ep.addr().await.unwrap(), guest_ep.addr().await.unwrap());

    let (host, guest) = tokio::join!(pairing::host(host_channel, &code, &host_addr, PAIR_DEADLINE), pairing::guest(guest_channel, &typo, &guest_addr, "Alex Kim", PAIR_DEADLINE));
    assert!(host.is_err() && guest.is_err());
    assert_eq!(mailbox.open(nameplate).await.err(), Some(MailboxError::Unknown));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_cross_cloud_in_order_and_a_close_reaches_the_other_side() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let mailbox = mailbox(&server);
    let (nameplate, mut host) = mailbox.allocate().await.unwrap();
    host.send(Phase::Pake, b"first".to_vec()).await.unwrap();
    let mut guest = mailbox.open(nameplate).await.unwrap();
    assert_eq!(guest.recv().await.unwrap().body, b"first".to_vec());
    host.close(Mood::Happy).await.unwrap();
    assert_eq!(guest.recv().await.err(), Some(MailboxError::Closed));
    server.stop().await;
}

/// A client of /codes that can send headers `WsMailbox` never would.
struct Raw {
    ws: tokio_websockets::WebSocketStream<tokio_websockets::MaybeTlsStream<TcpStream>>,
    status: StatusCode,
}

impl Raw {
    async fn connect(addr: SocketAddr, headers: &[(HeaderName, String)]) -> Result<Raw, tokio_websockets::Error> {
        let mut builder = ClientBuilder::new().uri(&format!("ws://{addr}/codes")).unwrap();
        for (name, value) in headers {
            builder = builder.add_header(name.clone(), HeaderValue::from_str(value).unwrap()).unwrap();
        }
        let (ws, response) = builder.connect().await?;
        Ok(Raw { ws, status: response.status() })
    }

    async fn send(&mut self, msg: &ClientMsg) {
        self.ws.send(Message::text(serde_json::to_string(msg).unwrap())).await.unwrap();
    }

    /// The server's next message, or None when it closed first.
    async fn recv(&mut self) -> Option<ServerMsg> {
        loop {
            let frame = self.ws.next().await?.ok()?;
            if let Some(text) = frame.as_text() {
                return Some(serde_json::from_str(text).unwrap());
            }
            if frame.is_close() {
                // Answer the close, so the server need not wait out its grace period for ours.
                let _ = self.ws.close().await;
                return None;
            }
        }
    }

    async fn finish(mut self) {
        self.send(&ClientMsg::Close { mood: Mood::Lonely }).await;
        while self.recv().await.is_some() {}
    }
}

fn name(text: &'static str) -> HeaderName {
    HeaderName::from_static(text)
}

/// The same request made with each of these headers gets the same answer: 101, and a nameplate.
#[tokio::test(flavor = "multi_thread")]
async fn codes_ignores_a_valid_token_a_bogus_token_and_a_session_cookie() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let addr = server.local_addr();

    server.auth().start_sign_in("ada@example.com").unwrap();
    eventually("a sign-in mail", async || !server.auth().pending_mail().unwrap().is_empty()).await;
    let mail = server.auth().pending_mail().unwrap().into_iter().find(|m| m.to == "ada@example.com").unwrap();
    let code = mail.body.split_whitespace().find(|w| w.len() == 8 && w.chars().all(|c| c.is_ascii_digit())).unwrap().to_owned();
    let session = server.auth().verify("ada@example.com", &code, "test").unwrap();
    let account = server.store().account_by_email("ada@example.com").unwrap().unwrap();
    let (secret, token) = server.auth().mint_token(&account.id, "laptop", Scope::Push, "").unwrap();
    assert_eq!(token.last_used_at, None);

    let bearer = |value: &str| (header::AUTHORIZATION, format!("Bearer {value}"));
    let cookies = |value: String| (header::COOKIE, value);
    let variants: Vec<(&str, Vec<(HeaderName, String)>)> = vec![
        ("nothing", vec![]),
        ("a valid token", vec![bearer(&secret)]),
        ("a bogus token", vec![bearer("ktrlr_cloud_not-a-token")]),
        ("a header that is no bearer", vec![(header::AUTHORIZATION, "Basic YWRhOnB3".into())]),
        ("a valid session cookie", vec![cookies(format!("ktrlr_cloud_session={session}; __Host-ktrlr_cloud_session={session}"))]),
        ("a bogus session cookie", vec![cookies("ktrlr_cloud_session=nope; __Host-ktrlr_cloud_session=nope".into())]),
        ("a token and a cookie", vec![bearer(&secret), cookies(format!("ktrlr_cloud_session={session}"))]),
    ];
    for (what, headers) in &variants {
        let mut raw = Raw::connect(addr, headers).await.unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(raw.status, StatusCode::SWITCHING_PROTOCOLS, "{what}");
        raw.send(&ClientMsg::Allocate).await;
        let Some(ServerMsg::Allocated { nameplate }) = raw.recv().await else { panic!("{what}: no nameplate") };
        assert!((1..=999).contains(&nameplate.0), "{what}: {nameplate:?}");
        raw.finish().await;
    }

    let used = server.auth().tokens(&account.id).unwrap();
    assert_eq!(used[0].last_used_at, None, "/codes never resolved the token");

    // The control: the API does resolve it, and then the same check would have caught /codes doing so.
    let me = api_get(addr, "/api/v1/me", &[("Authorization", &format!("Bearer {secret}"))]).await;
    assert_eq!(me, 200);
    let used = server.auth().tokens(&account.id).unwrap();
    assert!(used[0].last_used_at.is_some(), "the API records a token's use");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn codes_asks_for_no_sign_in_when_the_request_is_not_an_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let addr = server.local_addr();
    assert_eq!(api_get(addr, "/codes", &[]).await, 400, "a plain request is a bad request, not a 401");
    assert_eq!(api_get(addr, "/codes", &[("Authorization", "Bearer ktrlr_cloud_bogus")]).await, 400);
    assert_eq!(api_get(addr, "/codes", &[("Upgrade", "websocket"), ("Connection", "Upgrade"), ("Sec-WebSocket-Version", "8"), ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")]).await, 426);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn codes_refuses_a_request_that_carries_an_origin() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let addr = server.local_addr();
    let upgrade = [("Upgrade", "websocket"), ("Connection", "Upgrade"), ("Sec-WebSocket-Version", "13"), ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")];
    for origin in ["https://evil.example", "null", ""] {
        let mut headers = upgrade.to_vec();
        headers.push(("Origin", origin));
        assert_eq!(status_of(addr, "GET", "/codes", &headers).await, 403, "origin {origin:?}");
    }
    let mut raw = Raw::connect(addr, &[]).await.expect("a native client sends no Origin and is let in");
    assert_eq!(raw.status, StatusCode::SWITCHING_PROTOCOLS);
    raw.send(&ClientMsg::Allocate).await;
    assert!(matches!(raw.recv().await, Some(ServerMsg::Allocated { .. })));
    raw.finish().await;
    server.stop().await;
}

/// The status of a GET, written by hand.
async fn api_get(addr: SocketAddr, path: &str, headers: &[(&str, &str)]) -> u16 {
    status_of(addr, "GET", path, headers).await
}

/// The status of a request with any method, written by hand.
async fn status_of(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)]) -> u16 {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: 0\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    raw.split(' ').nth(1).and_then(|status| status.parse().ok()).unwrap()
}

fn forwarded(address: &str) -> Vec<(HeaderName, String)> {
    vec![(name("x-forwarded-for"), address.into())]
}

/// Allocates and keeps the connection, so the nameplate stays live.
async fn hold(addr: SocketAddr, headers: &[(HeaderName, String)]) -> (Raw, ServerMsg) {
    let mut raw = Raw::connect(addr, headers).await.unwrap();
    raw.send(&ClientMsg::Allocate).await;
    let answer = raw.recv().await.expect("an answer");
    (raw, answer)
}

#[tokio::test(flavor = "multi_thread")]
async fn without_trusted_proxies_the_forwarded_address_does_not_pick_the_limit_key() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let addr = server.local_addr();
    let mut held = Vec::new();
    for n in 1..=3 {
        let (raw, answer) = hold(addr, &forwarded(&format!("203.0.113.{n}"))).await;
        assert!(matches!(answer, ServerMsg::Allocated { .. }), "{answer:?}");
        held.push(raw);
    }
    let (_raw, fourth) = hold(addr, &forwarded("198.51.100.9")).await;
    assert_eq!(fourth, ServerMsg::Error { error: ErrorKind::RateLimited }, "one peer, one key, whatever the header says");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trusted_proxy_makes_the_forwarded_address_the_limit_key() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), r#", "trusted_proxies": ["127.0.0.1"]"#).await;
    let addr = server.local_addr();
    let mut held = Vec::new();
    for _ in 0..3 {
        let (raw, answer) = hold(addr, &forwarded("203.0.113.1")).await;
        assert!(matches!(answer, ServerMsg::Allocated { .. }), "{answer:?}");
        held.push(raw);
    }
    let (_raw, again) = hold(addr, &forwarded("203.0.113.1")).await;
    assert_eq!(again, ServerMsg::Error { error: ErrorKind::RateLimited }, "the same client holds three nameplates");
    let (_raw, other) = hold(addr, &forwarded("203.0.113.2")).await;
    assert!(matches!(other, ServerMsg::Allocated { .. }), "another client behind the proxy has its own: {other:?}");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_past_its_connection_cap_is_refused_until_one_of_its_connections_ends() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_with(dir.path(), MailboxConfig { max_connections_per_key: 3, handshake_timeout: PATIENT, ..MailboxConfig::default() }).await;
    let addr = server.local_addr();
    let mut open = Vec::new();
    for _ in 0..3 {
        open.push(Raw::connect(addr, &[]).await.unwrap());
    }
    let refused = Raw::connect(addr, &[]).await.err();
    assert!(refused.is_some(), "the fourth connection is refused");
    assert_eq!(mailbox(&server).allocate().await.err(), Some(MailboxError::RateLimited), "the client reads the 429 as a limit");

    drop(open.pop());
    eventually("a connection to be let in again", async || Raw::connect(addr, &[]).await.is_ok()).await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_server_answers_503_and_the_client_says_it_is_full() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_with(dir.path(), MailboxConfig { max_connections: 1, handshake_timeout: PATIENT, ..MailboxConfig::default() }).await;
    let addr = server.local_addr();
    let _held = Raw::connect(addr, &[]).await.unwrap();
    assert_eq!(status_of(addr, "GET", "/codes", &upgrade_headers()).await, 503);
    let full = mailbox(&server).allocate().await.err();
    assert!(matches!(&full, Some(MailboxError::Unreachable(why)) if why.contains("full")), "{full:?}");
    server.stop().await;
}

fn upgrade_headers() -> [(&'static str, &'static str); 4] {
    [("Connection", "Upgrade"), ("Upgrade", "websocket"), ("Sec-WebSocket-Version", "13"), ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_upgrades_and_asks_for_nothing_is_closed_at_the_deadline_and_gives_its_place_back() {
    let dir = tempfile::tempdir().unwrap();
    // timing: the deadline under test is real time; it is short so the test is, and a slow machine only makes it later
    let server = start_with(dir.path(), MailboxConfig { handshake_timeout: Duration::from_millis(300), max_connections_per_key: 1, ..MailboxConfig::default() }).await;
    let addr = server.local_addr();
    let mut silent = Raw::connect(addr, &[]).await.unwrap();
    assert_eq!(silent.status, StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(silent.recv().await, None, "the server closed it for saying nothing");

    // The key's one place is free again: with a cap of one, this connection is let in only after the first released it.
    eventually("the silent connection's place to come back", async || Raw::connect(addr, &[]).await.is_ok()).await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_get_upgrades_and_other_methods_are_refused_before_the_caps() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_with(dir.path(), MailboxConfig { max_connections_per_key: 1, handshake_timeout: PATIENT, ..MailboxConfig::default() }).await;
    let addr = server.local_addr();
    let _held = Raw::connect(addr, &[]).await.unwrap();
    assert_eq!(status_of(addr, "GET", "/codes", &upgrade_headers()).await, 429, "the key is full, as the control");
    for method in ["HEAD", "POST", "PUT", "DELETE", "OPTIONS"] {
        assert_eq!(status_of(addr, method, "/codes", &upgrade_headers()).await, 405, "{method}");
    }
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_server_ends_its_code_connections() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let (mut raw, answer) = hold(server.local_addr(), &[]).await;
    assert!(matches!(answer, ServerMsg::Allocated { .. }));
    server.stop().await;
    assert_eq!(raw.recv().await, None, "the server closed the connection");
}
