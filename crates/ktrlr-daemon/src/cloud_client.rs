//! The hub's HTTP client of a Ktrlr Cloud server: every call the daemon makes to it. `crates/ktrlr-daemon/tests/cloud.rs` runs each
//! against the real server.
//!
//! Every call has a deadline and follows no redirect, so the token goes only to the address in `cloud.url`.

use std::sync::Arc;
use std::time::Duration;

use ktrlr_cloud_proto::{Account, ApiError, Comment, CommentBody, Document, DocumentList, DocumentPush, DocumentPushed, Share, ShareCreate, ShareList, Thread, ThreadList, ThreadUpdate};
use ktrlr_proto::{ErrorKind, RpcError};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// A status check answers quickly or says the server is slow; a push may carry a few MiB.
const STATUS_DEADLINE: Duration = Duration::from_secs(10);
const PUSH_DEADLINE: Duration = Duration::from_secs(60);
const CONNECT_DEADLINE: Duration = Duration::from_secs(10);

/// Whose write the hub sends with its one token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Writer {
    /// The person who owns the token, with no badge, as their browser writes.
    Person,
    /// An agent session, under its name as the badge.
    Agent(String),
    /// Under the token's own name, which the server fills in.
    Token,
}

impl Writer {
    pub fn agent(&self) -> Option<&str> {
        match self {
            Writer::Agent(name) => Some(name),
            _ => None,
        }
    }

    pub fn is_person(&self) -> bool {
        *self == Writer::Person
    }
}

pub struct Client {
    base: String,
    token: String,
}

/// What went wrong with a call, kept apart so an op can say "nothing changed" or "sign in again".
#[derive(Debug)]
pub enum CallError {
    /// The server refused the token: 401, or 403 for a token without the scope.
    Refused(u16, String),
    /// The server answered with another error status.
    Server(u16, String),
    /// No answer: the address is wrong, the server is down, or the deadline passed.
    Unreachable(String),
}

impl CallError {
    pub fn into_rpc(self, after: &str) -> RpcError {
        match self {
            CallError::Refused(status, message) => RpcError::new(ErrorKind::Invalid, format!("Ktrlr Cloud refused the token ({status}: {message}){after}"))
                .hint("make a token with scope push on the cloud's account page, then run `ktrl cloud login`"),
            CallError::Server(status, message) => RpcError::new(if status == 404 { ErrorKind::NotFound } else { ErrorKind::Invalid }, format!("Ktrlr Cloud answered {status}: {message}{after}")),
            CallError::Unreachable(reason) => {
                RpcError::new(ErrorKind::Unavailable, format!("Ktrlr Cloud did not answer: {reason}{after}")).hint("check cloud.url in daemon.json and that the server runs")
            }
        }
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Refused(status, message) => write!(f, "the server refused the token ({status}: {message})"),
            CallError::Server(status, message) => write!(f, "the server answered {status}: {message}"),
            CallError::Unreachable(reason) => write!(f, "the server did not answer: {reason}"),
        }
    }
}

/// rustls's aws-lc-rs provider, which offers the hybrid X25519MLKEM768 group first and the classical groups after it, so a server
/// without ML-KEM still connects.
fn tls_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::aws_lc_rs::default_provider()
}

pub(crate) fn agent(deadline: Duration) -> ureq::Agent {
    let tls = TlsConfig::builder().provider(TlsProvider::Rustls).root_certs(RootCerts::WebPki).unversioned_rustls_crypto_provider(Arc::new(tls_provider())).build();
    ureq::Agent::config_builder()
        .timeout_global(Some(deadline))
        .timeout_connect(Some(CONNECT_DEADLINE))
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(concat!("ktrl/", env!("CARGO_PKG_VERSION")))
        .tls_config(tls)
        .build()
        .into()
}

impl Client {
    /// `base` is the server's address without a trailing `/`.
    pub fn new(base: &str, token: &str) -> Self {
        Client { base: base.trim_end_matches('/').to_owned(), token: token.trim().to_owned() }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }

    /// `GET /api/v1/me`: the account the token belongs to.
    pub fn me(&self) -> Result<Account, CallError> {
        let response = agent(STATUS_DEADLINE).get(self.url("/api/v1/me")).header("Authorization", self.bearer()).call();
        answer(response)
    }

    /// `DELETE /api/v1/tokens/self`: the server stops accepting this client's token.
    pub fn revoke_self(&self) -> Result<(), CallError> {
        let response = agent(STATUS_DEADLINE).delete(self.url("/api/v1/tokens/self")).header("Authorization", self.bearer()).call();
        answer_empty(response)
    }

    /// `PUT /api/v1/documents`: add or replace the document from this source.
    pub fn push(&self, push: &DocumentPush) -> Result<DocumentPushed, CallError> {
        let response = agent(PUSH_DEADLINE).put(self.url("/api/v1/documents")).header("Authorization", self.bearer()).send_json(push);
        answer(response)
    }

    /// `PUT /api/v1/documents/{id}/share`: make the document's read link, or set a new expiry on the one it has.
    /// `expires_in` is `""` (never), `1d`, `7d` or `30d`.
    pub fn share(&self, document: &str, expires_in: &str) -> Result<Share, CallError> {
        let body = ShareCreate { expires_in: expires_in.to_owned() };
        let response = agent(STATUS_DEADLINE).put(self.url(&format!("/api/v1/documents/{}/share", path_part(document)))).header("Authorization", self.bearer()).send_json(&body);
        answer(response)
    }

    /// `DELETE /api/v1/documents/{id}/share`: revoke the document's read link. A document with no link answers the same.
    pub fn unshare(&self, document: &str) -> Result<(), CallError> {
        let response = agent(STATUS_DEADLINE).delete(self.url(&format!("/api/v1/documents/{}/share", path_part(document)))).header("Authorization", self.bearer()).call();
        answer_empty(response)
    }

    /// `DELETE /api/v1/documents/{id}`: remove the document's copy with its link and threads. False when the server no
    /// longer holds it.
    pub fn delete(&self, document: &str) -> Result<bool, CallError> {
        let response = agent(STATUS_DEADLINE).delete(self.url(&format!("/api/v1/documents/{}", path_part(document)))).header("Authorization", self.bearer()).call();
        match answer_empty(response) {
            Ok(()) => Ok(true),
            Err(CallError::Server(404, _)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// `GET /api/v1/documents?machine=&project=&path=`: the document the server holds at this source, if any.
    pub fn held(&self, machine: &str, project: &str, path: &str) -> Result<Option<Document>, CallError> {
        let url = self.url(&format!("/api/v1/documents?machine={}&project={}&path={}&limit=1", path_part(machine), path_part(project), path_part(path)));
        let page: DocumentList = answer(agent(STATUS_DEADLINE).get(url).header("Authorization", self.bearer()).call())?;
        Ok(page.documents.into_iter().next().map(|d| d.document))
    }

    /// `GET /api/v1/documents`: the ids of every document the account holds, every page.
    pub fn document_ids(&self) -> Result<std::collections::HashSet<String>, CallError> {
        let mut ids = std::collections::HashSet::new();
        let mut after: Option<String> = None;
        loop {
            let path = match &after {
                Some(after) => format!("/api/v1/documents?limit=200&after={}", path_part(after)),
                None => "/api/v1/documents?limit=200".to_owned(),
            };
            let page: DocumentList = answer(agent(STATUS_DEADLINE).get(self.url(&path)).header("Authorization", self.bearer()).call())?;
            ids.extend(page.documents.into_iter().map(|d| d.document.id));
            match page.next {
                Some(next) => after = Some(next),
                None => return Ok(ids),
            }
        }
    }

    /// `GET /api/v1/shares`: the account's live read links, every page.
    pub fn shares(&self) -> Result<Vec<Share>, CallError> {
        let mut shares = Vec::new();
        let mut after = None;
        loop {
            let page: ShareList = answer(agent(STATUS_DEADLINE).get(self.url(&paged("/api/v1/shares", after.as_deref()))).header("Authorization", self.bearer()).call())?;
            shares.extend(page.shares);
            match page.next {
                Some(next) => after = Some(next),
                None => return Ok(shares),
            }
        }
    }

    /// `GET /api/v1/documents/{id}/threads`: the document's threads, oldest first, every page. A push between pages
    /// can move anchors, so `document_sha256` comes from the last page.
    pub fn threads(&self, document: &str) -> Result<ThreadList, CallError> {
        let path = format!("/api/v1/documents/{}/threads", path_part(document));
        let mut list: Option<ThreadList> = None;
        loop {
            let after = list.as_ref().and_then(|l| l.next.as_deref());
            let page: ThreadList = answer(agent(STATUS_DEADLINE).get(self.url(&paged(&path, after))).header("Authorization", self.bearer()).call())?;
            let next = page.next.clone();
            list = Some(match list {
                Some(mut all) => {
                    all.threads.extend(page.threads);
                    ThreadList { threads: all.threads, ..page }
                }
                None => page,
            });
            if next.is_none() {
                return Ok(list.expect("one page at least"));
            }
        }
    }

    /// `POST /api/v1/documents/{id}/threads/{thread}/comments`: a reply, as `writer`.
    pub fn reply(&self, document: &str, thread: &str, body: &str, writer: &Writer) -> Result<Comment, CallError> {
        let body = CommentBody { body: body.to_owned(), agent: writer.agent().map(str::to_owned), person: writer.is_person() };
        let url = self.url(&format!("/api/v1/documents/{}/threads/{}/comments", path_part(document), path_part(thread)));
        let response = self::agent(STATUS_DEADLINE).post(url).header("Authorization", self.bearer()).send_json(&body);
        answer(response)
    }

    /// `PATCH /api/v1/documents/{id}/threads/{thread}`: resolve the thread, or open it again.
    pub fn resolve(&self, document: &str, thread: &str, resolved: bool, writer: &Writer) -> Result<Thread, CallError> {
        let body = ThreadUpdate { resolved, agent: writer.agent().map(str::to_owned), person: writer.is_person() };
        let url = self.url(&format!("/api/v1/documents/{}/threads/{}", path_part(document), path_part(thread)));
        let response = self::agent(STATUS_DEADLINE).patch(url).header("Authorization", self.bearer()).send_json(&body);
        answer(response)
    }

    /// The read link anyone can open.
    pub fn share_url(&self, slug: &str) -> String {
        self.url(&format!("/s/{slug}"))
    }

    /// The document's page on the server.
    pub fn document_url(&self, document: &str) -> String {
        self.url(&format!("/documents/{document}"))
    }
}

/// `path` asking for the page after the cursor `after`, or the first page.
fn paged(path: &str, after: Option<&str>) -> String {
    match after {
        Some(after) => format!("{path}?after={}", path_part(after)),
        None => path.to_owned(),
    }
}

/// Document ids come from the server; this keeps one that holds a `/` or `?` from reaching another route.
fn path_part(id: &str) -> String {
    id.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn answer_empty(response: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<(), CallError> {
    match answer::<serde_json::Value>(response) {
        Ok(_) => Ok(()),
        // A 204 has no body, so it does not parse; the status alone says it worked.
        Err(CallError::Server(status, _)) if (200..300).contains(&status) => Ok(()),
        Err(e) => Err(e),
    }
}

fn answer<T: serde::de::DeserializeOwned>(response: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<T, CallError> {
    let mut response = response.map_err(|e| CallError::Unreachable(e.to_string()))?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().map_err(|e| CallError::Unreachable(format!("cannot read the answer: {e}")))?;
    if (200..300).contains(&status) {
        return serde_json::from_str(&text).map_err(|e| CallError::Server(status, format!("an answer this ktrl cannot read ({e}); is cloud.url a Ktrlr Cloud server?")));
    }
    let message = serde_json::from_str::<ApiError>(&text)
        .map(|e| e.error)
        .unwrap_or_else(|_| if (300..400).contains(&status) { "a redirect, which ktrl does not follow: check cloud.url".to_owned() } else { "no error text".to_owned() });
    Err(match status {
        401 | 403 => CallError::Refused(status, message),
        _ => CallError::Server(status, message),
    })
}

#[cfg(test)]
mod tests {
    use rustls::NamedGroup;

    #[test]
    fn cloud_calls_offer_post_quantum_key_exchange_first_with_a_classical_fallback() {
        let groups: Vec<NamedGroup> = super::tls_provider().kx_groups.iter().map(|group| group.name()).collect();
        assert_eq!(groups.first(), Some(&NamedGroup::X25519MLKEM768), "{groups:?}");
        assert!(groups.contains(&NamedGroup::X25519), "{groups:?}");
    }
}
