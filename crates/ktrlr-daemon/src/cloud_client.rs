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
        every_page(|after| {
            let path = match after {
                Some(after) => format!("/api/v1/documents?limit=200&after={}", path_part(after)),
                None => "/api/v1/documents?limit=200".to_owned(),
            };
            let page: DocumentList = answer(agent(STATUS_DEADLINE).get(self.url(&path)).header("Authorization", self.bearer()).call())?;
            ids.extend(page.documents.into_iter().map(|d| d.document.id));
            Ok(page.next)
        })?;
        Ok(ids)
    }

    /// `GET /api/v1/shares`: the account's live read links, every page.
    pub fn shares(&self) -> Result<Vec<Share>, CallError> {
        let mut shares = Vec::new();
        every_page(|after| {
            let page: ShareList = answer(agent(STATUS_DEADLINE).get(self.url(&paged("/api/v1/shares", after))).header("Authorization", self.bearer()).call())?;
            shares.extend(page.shares);
            Ok(page.next)
        })?;
        Ok(shares)
    }

    /// `GET /api/v1/documents/{id}/threads`: the document's threads, oldest first, every page. A push between pages
    /// can move anchors, so `document_sha256` comes from the last page.
    pub fn threads(&self, document: &str) -> Result<ThreadList, CallError> {
        let path = format!("/api/v1/documents/{}/threads", path_part(document));
        let mut threads = Vec::new();
        let mut last: Option<ThreadList> = None;
        every_page(|after| {
            let mut page: ThreadList = answer(agent(STATUS_DEADLINE).get(self.url(&paged(&path, after))).header("Authorization", self.bearer()).call())?;
            threads.append(&mut page.threads);
            let next = page.next.clone();
            last = Some(page);
            Ok(next)
        })?;
        Ok(ThreadList { threads, ..last.expect("one page at least") })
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

/// The most pages one list may have. The largest real list has a few.
const MAX_PAGES: usize = 500;

/// Reads a list to its last page. `fetch` takes the cursor to read after and answers the next one. A list that comes back to a cursor or
/// has more than `MAX_PAGES` pages is an error: a short list would make its missing entries look deleted.
fn every_page(mut fetch: impl FnMut(Option<&str>) -> Result<Option<String>, CallError>) -> Result<(), CallError> {
    let mut seen = std::collections::HashSet::new();
    let mut after: Option<String> = None;
    while seen.len() < MAX_PAGES {
        let Some(next) = fetch(after.as_deref())? else { return Ok(()) };
        if !seen.insert(next.clone()) {
            return Err(CallError::Server(200, "a list that starts again from an earlier page".into()));
        }
        after = Some(next);
    }
    Err(CallError::Server(200, format!("a list of more than {MAX_PAGES} pages")))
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
    use std::io::{BufRead, BufReader, Write};

    use rustls::NamedGroup;

    /// Far above `MAX_PAGES`, so a client that never stops gets a refused connection and not a test that hangs.
    const REQUESTS: usize = 2 * super::MAX_PAGES;

    /// A cloud that answers its first `REQUESTS` requests with `page` of the request's number.
    fn cloud(page: impl Fn(usize) -> String + Send + 'static) -> super::Client {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for (n, stream) in listener.incoming().take(REQUESTS).enumerate() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                while lines.next().is_some_and(|line| line.is_ok_and(|line| !line.is_empty())) {}
                let body = page(n);
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        super::Client::new(&base, "token".into())
    }

    #[test]
    fn a_list_whose_pages_never_end_is_an_error_and_not_a_short_list() {
        let same = cloud(|_| r#"{"documents": [], "shares": [], "next": "a"}"#.into());
        assert!(matches!(same.document_ids(), Err(super::CallError::Server(..))));
        assert!(matches!(same.shares(), Err(super::CallError::Server(..))));
        let growing = cloud(|n| format!(r#"{{"documents": [], "shares": [], "next": "{n}"}}"#));
        assert!(matches!(growing.shares(), Err(super::CallError::Server(..))));
        let threads = cloud(|_| r#"{"document_sha256": "", "viewer": {}, "threads": [], "next": "a"}"#.into());
        assert!(matches!(threads.threads("d"), Err(super::CallError::Server(..))));
    }

    #[test]
    fn every_page_of_a_list_is_in_the_answer() {
        let document =
            |n: usize| format!(r#"{{"id": "d{n}", "machine": "m", "project": "p", "path": "a.md", "kind": "markdown", "sha256": "", "size": 0, "version": 1, "created_at": "", "updated_at": ""}}"#);
        let next = |n: usize| if n == 0 { r#", "next": "a""# } else { "" };
        let documents = cloud(move |n| format!(r#"{{"documents": [{{"link": null, {}]{}}}"#, &document(n)[1..], next(n)));
        assert_eq!(documents.document_ids().ok(), Some(["d0".to_owned(), "d1".to_owned()].into()));
        let shares = cloud(move |n| format!(r#"{{"shares": [{{"id": "s{n}", "slug": "", "document": {}, "created_at": ""}}]{}}}"#, document(n), next(n)));
        assert_eq!(shares.shares().ok().map(|all| all.into_iter().map(|share| share.id).collect::<Vec<_>>()), Some(vec!["s0".to_owned(), "s1".to_owned()]));
        let threads =
            cloud(move |n| format!(r#"{{"document_sha256": "v{n}", "viewer": {{}}, "threads": [{{"id": "t{n}", "author": {{"name": "Ada"}}, "created_at": "", "comments": []}}]{}}}"#, next(n)));
        let list = threads.threads("d").ok().expect("both pages");
        assert_eq!(list.threads.iter().map(|thread| thread.id.as_str()).collect::<Vec<_>>(), ["t0", "t1"]);
        assert_eq!(list.document_sha256, "v1", "the last page's");
    }

    #[test]
    fn cloud_calls_offer_post_quantum_key_exchange_first_with_a_classical_fallback() {
        let groups: Vec<NamedGroup> = super::tls_provider().kx_groups.iter().map(|group| group.name()).collect();
        assert_eq!(groups.first(), Some(&NamedGroup::X25519MLKEM768), "{groups:?}");
        assert!(groups.contains(&NamedGroup::X25519), "{groups:?}");
    }
}
