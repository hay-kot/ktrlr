//! `GET /codes`: the session sharing code server over WebSocket, served by `ktrlr-share-mailbox`. Sharing needs a Cloud
//! server but no Cloud account, so this route knows nothing of accounts: its state holds the mailbox and the config
//! (for `trusted_proxies`) and no `Auth` or `Store`, and it reads no `Authorization` header and no cookie. Whatever
//! a client sends there is ignored, never refused and never looked up.
//!
//! The router is merged outside the `request_deadline` layer, as the live streams are: that layer times the answer's
//! headers, which for an upgrade is the 101, but the connection that follows lives for the nameplate's ten minutes and
//! is bounded by the mailbox's own deadlines. It uses none of the API's limiters either: the mailbox keeps its own
//! (per-key rate, plates and connections), counted by the client address under `trusted_proxies`. Nothing here
//! touches the database or the data folder.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use share_mailbox::{MailboxServer, RateKey, Refused};
use tokio::sync::watch;
use tokio::time::timeout_at;

use crate::config::Config;
use crate::http::client_addr;

#[derive(Clone)]
pub struct CodesState {
    pub mailbox: MailboxServer,
    pub config: watch::Receiver<Arc<Config>>,
}

pub fn router(state: CodesState) -> Router {
    Router::new().route("/codes", any(connect)).with_state(state)
}

/// The fixed string RFC 6455 appends to the client's key before it hashes it.
const WEBSOCKET_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// How long a refused client should wait before it asks again, in seconds.
const RETRY_AFTER: &str = "30";

async fn connect(State(state): State<CodesState>, ConnectInfo(peer): ConnectInfo<SocketAddr>, mut request: Request) -> Response {
    // `any`, not `get`: axum would send HEAD to this handler too, and a WebSocket upgrade is a GET. Every other method
    // is refused before the connection counts against a cap.
    if request.method() != Method::GET {
        return (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET")], "GET only").into_response();
    }
    // Browsers add Origin to every WebSocket handshake and the app and `ktrl` never do, so a page cannot drive the code
    // server from a visitor's browser, where it would count against that visitor's address.
    if request.headers().contains_key(header::ORIGIN) {
        return (StatusCode::FORBIDDEN, "the code server takes no requests from a browser page").into_response();
    }
    let accept = match websocket_accept(request.headers()) {
        Ok(accept) => accept,
        Err(refusal) => return refusal.into_response(),
    };
    let Some(on_upgrade) = request.extensions_mut().remove::<OnUpgrade>() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "this connection cannot upgrade").into_response();
    };
    let key = RateKey::new(client_addr(&state.config.borrow(), peer, request.headers()));
    let admission = match state.mailbox.admit(key) {
        Ok(admission) => admission,
        Err(Refused::KeyFull) => return busy(StatusCode::TOO_MANY_REQUESTS),
        Err(Refused::ServerFull) => return busy(StatusCode::SERVICE_UNAVAILABLE),
    };
    let mailbox = state.mailbox.clone();
    tokio::spawn(async move {
        let Ok(Ok(upgraded)) = timeout_at(admission.handshake_deadline(), on_upgrade).await else { return };
        let ws = share_mailbox::websocket_builder().serve(TokioIo::new(upgraded));
        mailbox.run_connection(ws, admission).await;
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_ACCEPT, accept)
        .body(Body::empty())
        .expect("a fixed set of valid headers")
}

fn busy(status: StatusCode) -> Response {
    (status, [(header::RETRY_AFTER, RETRY_AFTER)], "the code server is busy").into_response()
}

/// Why a request is not a WebSocket upgrade the route will take.
#[derive(Debug)]
enum Refusal {
    NotAnUpgrade(&'static str),
    WrongVersion,
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        match self {
            Refusal::NotAnUpgrade(why) => (StatusCode::BAD_REQUEST, why).into_response(),
            Refusal::WrongVersion => (StatusCode::UPGRADE_REQUIRED, [(header::SEC_WEBSOCKET_VERSION, "13")], "WebSocket version 13 only").into_response(),
        }
    }
}

/// The `Sec-WebSocket-Accept` value for an upgrade request, or why the request is refused.
fn websocket_accept(headers: &HeaderMap) -> Result<String, Refusal> {
    if !lists(headers, header::CONNECTION, "upgrade") || !lists(headers, header::UPGRADE, "websocket") {
        return Err(Refusal::NotAnUpgrade("this address speaks WebSocket only"));
    }
    if headers.get(header::SEC_WEBSOCKET_VERSION).and_then(|v| v.to_str().ok()).map(str::trim) != Some("13") {
        return Err(Refusal::WrongVersion);
    }
    let Some(key) = headers.get(header::SEC_WEBSOCKET_KEY).and_then(|v| v.to_str().ok()).map(str::trim) else {
        return Err(Refusal::NotAnUpgrade("no Sec-WebSocket-Key"));
    };
    if STANDARD.decode(key).map_or(true, |bytes| bytes.len() != 16) {
        return Err(Refusal::NotAnUpgrade("Sec-WebSocket-Key is not 16 bytes in base64"));
    }
    let mut hash = sha1_smol::Sha1::new();
    hash.update(key.as_bytes());
    hash.update(WEBSOCKET_GUID);
    Ok(STANDARD.encode(hash.digest().bytes()))
}

/// Whether the header, in any of its lines, lists `token` among its comma-separated values.
fn lists(headers: &HeaderMap, name: header::HeaderName, token: &str) -> bool {
    headers.get_all(name).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).any(|v| v.trim().eq_ignore_ascii_case(token))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upgrade_request(key: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONNECTION, "keep-alive, Upgrade".parse().unwrap());
        headers.insert(header::UPGRADE, "WebSocket".parse().unwrap());
        headers.insert(header::SEC_WEBSOCKET_VERSION, "13".parse().unwrap());
        headers.insert(header::SEC_WEBSOCKET_KEY, key.parse().unwrap());
        headers
    }

    #[test]
    fn the_accept_value_is_the_one_rfc_6455_gives() {
        assert_eq!(websocket_accept(&upgrade_request("dGhlIHNhbXBsZSBub25jZQ==")).unwrap(), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn a_request_that_is_not_a_websocket_upgrade_is_refused() {
        let refused = |headers: &HeaderMap| websocket_accept(headers).err().map(|refusal| refusal.into_response().status());
        let mut plain = upgrade_request("dGhlIHNhbXBsZSBub25jZQ==");
        plain.remove(header::UPGRADE);
        assert_eq!(refused(&plain), Some(StatusCode::BAD_REQUEST));
        let mut old = upgrade_request("dGhlIHNhbXBsZSBub25jZQ==");
        old.insert(header::SEC_WEBSOCKET_VERSION, "8".parse().unwrap());
        assert_eq!(refused(&old), Some(StatusCode::UPGRADE_REQUIRED));
        assert_eq!(refused(&upgrade_request("not base64!")), Some(StatusCode::BAD_REQUEST));
        assert_eq!(refused(&upgrade_request("dG9vIHNob3J0")), Some(StatusCode::BAD_REQUEST));
    }
}
