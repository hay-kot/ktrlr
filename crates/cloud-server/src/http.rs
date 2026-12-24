//! The HTTP surface: health and version probes, the `/api` namespace, and the web app for every other path.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock};

use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, DefaultBodyLimit, MatchedPath, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{AppendHeaders, IntoResponse, Response};
use axum::routing::{any, delete, get, patch, post, put};
use axum::{Json, Router};
use ktrlr_cloud_proto::{
    Account, AccountUpdate, ApiError, ApiToken, Comment, CommentBody, DocumentKind, DocumentList, DocumentPush, DocumentPushed, Health, ProjectList, PushRegister, PushRegistered, PushSend, PushSent,
    SearchHit, ShareCreate, ShareList, SharedDocument, SignInStart, SignInVerify, Thread, ThreadCreate, ThreadList, ThreadUpdate, TokenCreate, TokenCreated, Version, Viewer,
};
use memory_serve::CacheControl;
use share_mailbox::MailboxServer;
use tokio::sync::watch;
use tower_http::trace::TraceLayer;

use crate::auth::{Auth, AuthError, Clock, Credential, KNOWN_BROWSER_MS, Principal, SESSION_TTL_MS, Scope, Via};
use crate::codes::{self, CodesState};
use crate::config::{Config, checked_email};
use crate::documents::{self, SourceFilter};
use crate::guard::{Limiter, client_ip, limit_key};
use crate::live::{Change, Hub};
use crate::push::{self, Device, Notification, Relay, SendError, Unavailable};
use crate::search::{DEFAULT_LIMIT, MAX_QUERY};
use crate::shares;
use crate::store::{self, PageAt, Store};
use crate::threads::{Actor, Doc, Readers};
use crate::usercontent::{self, FrameFor, FrameKey};

/// The session cookie on https. `__Host-` makes the browser refuse it unless it is Secure, for this host only and
/// for path `/`, so a sibling subdomain cannot plant one.
pub const SESSION_COOKIE: &str = "__Host-ktrlr_cloud_session";
/// The session cookie on plain-http loopback, where a Secure cookie would not stick in every browser.
pub const LOOPBACK_SESSION_COOKIE: &str = "ktrlr_cloud_session";
/// The mark of a browser that signed in before ([`Auth::mark_browser`]), named like the session cookie for the same reasons.
pub const KNOWN_COOKIE: &str = "__Host-ktrlr_cloud_known";
pub const LOOPBACK_KNOWN_COOKIE: &str = "ktrlr_cloud_known";

/// `wasm-unsafe-eval` lets the reader compile Shiki's Oniguruma regex engine; it allows WebAssembly only, not `eval`.
const PAGE_CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; img-src 'self' data:; \
    style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/// The app's CSP: [`PAGE_CSP`], plus the usercontent origin as the one place a frame may load from.
fn page_csp(config: &Config) -> HeaderValue {
    let frames = config.usercontent_url.as_deref().map(|url| format!("; frame-src {}", url.trim_end_matches('/')));
    match frames {
        // validate() made usercontent_url a plain origin, so this always parses; without it the app frames nothing.
        Some(frames) => HeaderValue::from_str(&format!("{PAGE_CSP}{frames}")).unwrap_or(HeaderValue::from_static(PAGE_CSP)),
        None => HeaderValue::from_static(PAGE_CSP),
    }
}

const HOUR_MS: i64 = 60 * 60 * 1000;
const MAX_DISPLAY_NAME: usize = 64;
/// The largest sign-in request body: an address of at most 254 bytes and a code, with room for JSON escapes.
const AUTH_BODY_BYTES: usize = 4 * 1024;
const PUSH_BODY_BYTES: usize = 4 * 1024;

/// Per-key budgets, after Hive's `core/limits.go`.
///
/// Sign-in counts each (client, email) pair on its own, so one address cannot spend another's code requests or
/// tries; the per-email budgets are higher ceilings that bound mail to one inbox and guesses at one code across
/// many addresses (audit M2).
///
/// A few addresses can spend a per-email budget, so a browser that signed in to that email before does not count there: it has
/// the budget of one client for itself, inside one that all such browsers of the email share, and after that the strangers'
/// (audit M13). A sign-in from a new browser can still have to wait during such an attack.
pub struct Limits {
    codes: SignInLimits,
    checks: SignInLimits,
    writes_per_account: Limiter,
    /// A hub pushes a whole Drive folder at once, so pushes get their own, larger budget.
    pushes_per_account: Limiter,
    /// Comment writes: a conversation is quicker than account changes, so its budget is per minute.
    comments_per_account: Limiter,
    /// Reads that anyone with a link can make, and the thread and search reads behind them, all under the store's
    /// one lock: per client address, so one reader cannot slow everyone (audit M7).
    reads_per_client: Limiter,
    /// Search costs more than a read and grows with the whole index (audit L3).
    searches_per_account: Limiter,
    push_registers_per_ip: Limiter,
    /// A hub sends for every phone it knows, from one address.
    push_sends_per_ip: Limiter,
    push_sends_per_device: Limiter,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            codes: SignInLimits::codes(),
            checks: SignInLimits::checks(),
            writes_per_account: Limiter::new(60, HOUR_MS),
            pushes_per_account: Limiter::new(600, HOUR_MS),
            comments_per_account: Limiter::new(30, 60 * 1000),
            reads_per_client: Limiter::new(300, 60 * 1000),
            searches_per_account: Limiter::new(60, 60 * 1000),
            push_registers_per_ip: Limiter::new(30, HOUR_MS),
            push_sends_per_ip: Limiter::new(600, HOUR_MS),
            push_sends_per_device: Limiter::new(120, HOUR_MS),
        }
    }
}

/// The budgets of one kind of sign-in request.
struct SignInLimits {
    per_ip: Limiter,
    /// A client's requests for one email, and a known browser's.
    per_client_email: Limiter,
    per_email: Limiter,
    /// What all known browsers of an email share, apart from `per_email` so that strangers cannot spend it. Without it a pile
    /// of marks could ask for code after code, and each new code starts the wrong tries again.
    per_known_email: Limiter,
}

impl SignInLimits {
    fn codes() -> SignInLimits {
        let per_hour = |count| Limiter::new(count, HOUR_MS);
        SignInLimits { per_ip: per_hour(10), per_client_email: per_hour(3), per_email: per_hour(10), per_known_email: per_hour(10) }
    }

    fn checks() -> SignInLimits {
        let per_ten_minutes = |count| Limiter::new(count, 10 * 60 * 1000);
        SignInLimits { per_ip: per_ten_minutes(30), per_client_email: per_ten_minutes(10), per_email: per_ten_minutes(50), per_known_email: per_ten_minutes(50) }
    }

    /// Counts one request for `email` against the budgets that apply to who sent it, or answers the seconds to wait. A known
    /// browser whose budgets are spent counts as a stranger, as it would without its mark: other marks must not shut a
    /// person out.
    fn allow(&self, client: &str, known: Option<&str>, email: &str, now: i64) -> Result<(), u64> {
        self.per_ip.allow(client, now)?;
        let as_known = known.map(|browser| {
            // The browser's own limit first: what it is refused must not count against the other known browsers.
            self.per_client_email.allow(&format!("browser {browser} {email}"), now)?;
            self.per_known_email.allow(email, now)
        });
        if as_known == Some(Ok(())) {
            return Ok(());
        }
        let as_stranger = self.per_client_email.allow(&format!("{client} {email}"), now).and_then(|()| self.per_email.allow(email, now));
        as_stranger.map_err(|wait| as_known.and_then(Result::err).map_or(wait, |known_wait| wait.min(known_wait)))
    }
}

#[derive(Clone)]
pub struct AppState {
    pub store: Store,
    pub config: watch::Receiver<Arc<Config>>,
    pub auth: Auth,
    pub limits: Arc<Limits>,
    pub clock: Clock,
    pub live: Hub,
    pub relay: Relay,
    /// Signs the frame URLs of HTML documents (`usercontent`).
    pub frames: FrameKey,
    /// The session sharing code server behind `/codes` (`codes`).
    pub codes: MailboxServer,
}

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/healthz", get(healthz))
        .route("/version", get(version))
        // An address and a code fit in far less; the default 2 MiB let one request plant a huge limiter key.
        .route("/api/v1/auth/code", post(start_code).layer(DefaultBodyLimit::max(AUTH_BODY_BYTES)))
        .route("/api/v1/auth/verify", post(verify_code).layer(DefaultBodyLimit::max(AUTH_BODY_BYTES)))
        .route("/api/v1/auth/sign-out", post(sign_out))
        .route("/api/v1/auth/sign-out-others", post(sign_out_others))
        .route("/api/v1/me", get(me).patch(update_me))
        .route("/api/v1/tokens", get(list_tokens).post(create_token))
        .route("/api/v1/tokens/self", delete(revoke_own_token))
        .route("/api/v1/tokens/{id}", delete(revoke_token))
        .route(
            "/api/v1/documents",
            put(push_document)
                .get(list_documents)
                // JSON escapes can grow a document's text; the handler holds it to MAX_CONTENT_BYTES.
                .layer(DefaultBodyLimit::max(4 * documents::MAX_CONTENT_BYTES)),
        )
        .route("/api/v1/documents/{id}", get(get_document).delete(delete_document))
        .route("/api/v1/projects", get(list_projects))
        .route("/api/v1/documents/{id}/share", put(share_document).delete(unshare_document))
        .route("/api/v1/shares", get(list_shares))
        .route("/api/v1/search", get(search))
        .route("/api/v1/public/{slug}", get(public_document))
        // Threads and their events answer the same way for the owner (by document id) and for a link's readers
        // (by slug).
        .route("/api/v1/documents/{doc}/threads", get(list_threads).post(create_thread))
        .route("/api/v1/public/{doc}/threads", get(list_threads).post(create_thread))
        .route("/api/v1/documents/{doc}/threads/{thread}", patch(resolve_thread))
        .route("/api/v1/public/{doc}/threads/{thread}", patch(resolve_thread))
        .route("/api/v1/documents/{doc}/threads/{thread}/comments", post(reply_thread))
        .route("/api/v1/public/{doc}/threads/{thread}/comments", post(reply_thread))
        .route("/api/v1/documents/{doc}/comments/{comment}", patch(edit_comment).delete(delete_comment))
        .route("/api/v1/public/{doc}/comments/{comment}", patch(edit_comment).delete(delete_comment))
        .route("/push/register", post(push_register).layer(DefaultBodyLimit::max(PUSH_BODY_BYTES)))
        .route("/push/send", post(push_send).layer(DefaultBodyLimit::max(PUSH_BODY_BYTES)))
        // Unknown API paths answer as an API, not with the web app's page.
        .route("/api", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found))
        .with_state(state.clone());
    let streams = Router::new().route("/api/v1/documents/{doc}/events", get(document_events)).route("/api/v1/public/{doc}/events", get(document_events)).with_state(state.clone());
    let codes = codes::router(CodesState { mailbox: state.codes.clone(), config: state.config.clone() });
    api.merge(web_app())
        // A layer wraps only the routes added before it, so the streams, merged after, stay open for as long as a
        // reader watches, and so does a `/codes` connection, which lives as long as its nameplate.
        .layer(middleware::from_fn_with_state(state.clone(), request_deadline))
        .merge(streams)
        .merge(codes)
        .layer(middleware::from_fn(cross_origin_guard))
        .layer(middleware::from_fn_with_state(state.clone(), security_headers))
        // Outside the app's own layers: the usercontent host gets none of the app's routes or headers.
        .layer(middleware::from_fn_with_state(state, split_origins))
        .layer(TraceLayer::new_for_http().make_span_with(|request: &Request| {
            tracing::debug_span!(
                "request",
                method = %request.method(),
                path = %logged_path(request.uri().path()),
            )
        }))
}

/// The path as the trace log shows it: without a frame URL's token or a share link's slug, which open a document to whoever
/// holds them, and without the query.
fn logged_path(path: &str) -> std::borrow::Cow<'_, str> {
    if path.starts_with(usercontent::RAW_PREFIX) {
        return "/raw/<token>".into();
    }
    for prefix in ["/s/", "/api/v1/public/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            let after = rest.find('/').map_or("", |at| &rest[at..]);
            return format!("{prefix}<slug>{after}").into();
        }
    }
    path.into()
}

/// Sends a request for the usercontent host to [`usercontent::serve`], and every other request to the app.
async fn split_origins(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let host = request.headers().get(header::HOST).and_then(|h| h.to_str().ok());
    if usercontent::is_usercontent_host(&state.config.borrow(), host) {
        return within_deadline(&state, usercontent::serve(state.clone(), request)).await;
    }
    next.run(request).await
}

async fn request_deadline(State(state): State<AppState>, request: Request, next: Next) -> Response {
    within_deadline(&state, next.run(request)).await
}

/// Answers 408 when `timeouts.request` passes before the answer's headers, which covers reading the request body.
/// A streamed answer body is not timed.
async fn within_deadline(state: &AppState, answer: impl Future<Output = Response>) -> Response {
    let limit = state.config.borrow().timeouts.request();
    match tokio::time::timeout(limit, answer).await {
        Ok(response) => response,
        Err(_) => fail(StatusCode::REQUEST_TIMEOUT, "the request took too long".into()),
    }
}

fn web_app() -> Router {
    #[cfg(debug_assertions)]
    if let Some(dist) = crate::dev_web::dist() {
        return crate::dev_web::router(dist);
    }
    embedded_web_app()
}

/// memory-serve leaks its assets into `'static` when it builds a router, so it is built once per process.
fn embedded_web_app() -> Router {
    static WEB: OnceLock<Router> = OnceLock::new();
    WEB.get_or_init(|| {
        memory_serve::load!()
            .index_file(Some("/index.html"))
            // The app routes on the client: a deep link gets the page, and the page shows what it names.
            .fallback(Some("/index.html"))
            .fallback_status(StatusCode::OK)
            // The page names the hashed bundle of the release that served it, so it must never outlive a deploy.
            .html_cache_control(CacheControl::NoCache)
            .into_router()
    })
    .clone()
}

async fn security_headers(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let api = path.starts_with("/api") || path.starts_with("/push/");
    // A shared link is for the people it was sent to, not for search engines.
    let shared = path.starts_with("/s/") || path.starts_with("/api/v1/public/");
    let mut response = next.run(request).await;
    let h = response.headers_mut();
    h.insert(header::CONTENT_SECURITY_POLICY, page_csp(&state.config.borrow()));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    // The app uses no camera, microphone, location or the like, so nothing it frames or loads may ask (audit D5).
    h.insert("permissions-policy", HeaderValue::from_static(usercontent::PERMISSIONS_POLICY));
    // Only when people reach the app over https: on plain http the browser ignores it, and on localhost it would
    // pin every other local server to https for a year (audit D1).
    if state.config.borrow().public_url.as_deref().is_some_and(|url| url.starts_with("https://")) {
        h.insert(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=31536000"));
    }
    if shared {
        h.insert("x-robots-tag", HeaderValue::from_static("noindex, nofollow"));
    }
    if api {
        // Answers carry secrets and account data; no cache along the way may keep them.
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// Refuses a cross-site write made with the browser's cookies, as Go's `http.CrossOriginProtection` does:
/// `Sec-Fetch-Site` decides when the browser sends it, else `Origin` must name this host. A request with neither
/// comes from no browser, and one with an `Authorization` header carries its own proof: a cross-site page cannot
/// set that header without a CORS preflight, which this server never grants.
async fn cross_origin_guard(request: Request, next: Next) -> Response {
    if matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS) || request.headers().contains_key(header::AUTHORIZATION) {
        return next.run(request).await;
    }
    let headers = request.headers();
    let allowed = match headers.get("sec-fetch-site").map(|v| v.to_str().unwrap_or("")) {
        Some(site) => matches!(site, "same-origin" | "none"),
        None => match headers.get(header::ORIGIN) {
            None => true,
            Some(origin) => {
                let origin = origin.to_str().unwrap_or("");
                let host = origin.split_once("://").map(|(_, host)| host);
                host.is_some() && host == headers.get(header::HOST).and_then(|h| h.to_str().ok())
            }
        },
    };
    if allowed { next.run(request).await } else { fail(StatusCode::FORBIDDEN, "cross-origin request refused".into()) }
}

/// An `/api` error: its status and the words for `ApiError`.
pub struct ApiFail {
    status: StatusCode,
    message: String,
    retry_after: Option<u64>,
}

impl ApiFail {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        ApiFail { status, message: message.into(), retry_after: None }
    }

    fn limited(retry_after: u64) -> Self {
        ApiFail { status: StatusCode::TOO_MANY_REQUESTS, message: "too many requests: try again later".into(), retry_after: Some(retry_after) }
    }
}

impl From<AuthError> for ApiFail {
    fn from(e: AuthError) -> Self {
        let status = match &e {
            AuthError::Unauthenticated(_) => StatusCode::UNAUTHORIZED,
            AuthError::Forbidden(_) => StatusCode::FORBIDDEN,
            AuthError::Invalid(_) => StatusCode::BAD_REQUEST,
            AuthError::NotFound(_) => StatusCode::NOT_FOUND,
            AuthError::Conflict(_) => StatusCode::CONFLICT,
            AuthError::TooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            AuthError::Internal(e) => {
                tracing::error!(error = %format!("{e:#}"), "request failed");
                return ApiFail::new(StatusCode::INTERNAL_SERVER_ERROR, "internal error");
            }
        };
        ApiFail::new(status, e.to_string())
    }
}

impl From<JsonRejection> for ApiFail {
    fn from(e: JsonRejection) -> Self {
        let status = match e.status() {
            StatusCode::PAYLOAD_TOO_LARGE => StatusCode::PAYLOAD_TOO_LARGE,
            _ => StatusCode::BAD_REQUEST,
        };
        ApiFail::new(status, e.body_text())
    }
}

impl IntoResponse for ApiFail {
    fn into_response(self) -> Response {
        let mut response = fail(self.status, self.message);
        if let Some(secs) = self.retry_after {
            response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        response
    }
}

fn fail(status: StatusCode, error: String) -> Response {
    (status, Json(ApiError { error })).into_response()
}

type ApiResult<T> = Result<T, ApiFail>;

/// Runs a database call off the async workers.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, AuthError> + Send + 'static) -> ApiResult<T> {
    match tokio::task::spawn_blocking(f).await {
        Ok(result) => result.map_err(ApiFail::from),
        Err(e) => Err(AuthError::Internal(e.into()).into()),
    }
}

impl AppState {
    fn now(&self) -> i64 {
        (self.clock)()
    }

    fn frame_url(&self, via: FrameFor, sha256: &str) -> Option<String> {
        usercontent::frame_url(&self.config.borrow(), &self.frames, via, sha256, self.now())
    }

    fn limit(&self, limiter: &Limiter, key: &str) -> ApiResult<()> {
        limiter.allow(key, self.now()).map_err(ApiFail::limited)
    }

    fn client(&self, peer: SocketAddr, headers: &HeaderMap) -> String {
        limit_key(client_addr(&self.config.borrow(), peer, headers))
    }

    /// Whether the session cookie must be Secure: always, unless the server is reached over plain http, which
    /// `public_url` says, or the loopback `Host` says when there is none.
    fn secure_cookie(&self, headers: &HeaderMap) -> bool {
        match &self.config.borrow().public_url {
            Some(url) => url.starts_with("https://"),
            None => !headers.get(header::HOST).and_then(|h| h.to_str().ok()).is_some_and(is_loopback_host),
        }
    }

    fn cookie_name(&self, headers: &HeaderMap) -> &'static str {
        if self.secure_cookie(headers) { SESSION_COOKIE } else { LOOPBACK_SESSION_COOKIE }
    }

    fn known_cookie_name(&self, headers: &HeaderMap) -> &'static str {
        if self.secure_cookie(headers) { KNOWN_COOKIE } else { LOOPBACK_KNOWN_COOKIE }
    }

    fn session_cookie(&self, headers: &HeaderMap, value: &str, max_age_secs: i64) -> HeaderValue {
        self.cookie(headers, self.cookie_name(headers), value, max_age_secs)
    }

    fn known_cookie(&self, headers: &HeaderMap, email: &str) -> ApiResult<HeaderValue> {
        Ok(self.cookie(headers, self.known_cookie_name(headers), &self.auth.mark_browser(email)?, KNOWN_BROWSER_MS / 1000))
    }

    fn cookie(&self, headers: &HeaderMap, name: &str, value: &str, max_age_secs: i64) -> HeaderValue {
        let secure = if self.secure_cookie(headers) { "; Secure" } else { "" };
        let cookie = format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}{secure}");
        HeaderValue::from_str(&cookie).expect("cookie values are URL-safe base64, digits and dots")
    }

    fn session_value(&self, headers: &HeaderMap) -> Option<String> {
        cookie_value(headers, self.cookie_name(headers))
    }

    /// The browser behind the request, when it signed in to `email` before.
    fn known_browser(&self, headers: &HeaderMap, email: &str) -> Option<String> {
        self.auth.known_browser(email, &cookie_value(headers, self.known_cookie_name(headers))?)
    }

    /// Who is asking. A bearer token beats a cookie, so an agent's call is never taken for the person's browser.
    async fn principal(&self, headers: &HeaderMap) -> ApiResult<Principal> {
        let auth = self.auth.clone();
        if let Some(value) = headers.get(header::AUTHORIZATION) {
            let secret = value.to_str().ok().and_then(|v| v.strip_prefix("Bearer ")).map(|v| v.trim().to_owned()).ok_or_else(|| ApiFail::new(StatusCode::UNAUTHORIZED, "invalid token"))?;
            return blocking(move || auth.resolve_token(&secret)).await;
        }
        let value = self.session_value(headers).ok_or_else(|| ApiFail::new(StatusCode::UNAUTHORIZED, "not signed in"))?;
        blocking(move || auth.resolve_session(&value)).await
    }

    /// The caller, when it signed in through the browser. Tokens and the account itself are managed only there,
    /// so a leaked token cannot mint more or rename its owner.
    async fn session_principal(&self, headers: &HeaderMap) -> ApiResult<Principal> {
        let principal = self.principal(headers).await?;
        if principal.via != Via::Session {
            return Err(ApiFail::new(StatusCode::FORBIDDEN, "sign in on the web to do this: a token cannot"));
        }
        self.limit(&self.limits.writes_per_account, &principal.account.id)?;
        Ok(principal)
    }
}

/// The client behind a request: the peer, or the address `X-Forwarded-For` names when the peer is one of
/// `trusted_proxies`. Every per-client limit counts by this, `/codes` included.
pub(crate) fn client_addr(config: &Config, peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
    // trusted_proxies was checked when the config loaded; a bad value never gets here.
    let proxies = config.proxies().unwrap_or_default();
    let forwarded = headers.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok());
    client_ip(peer.ip(), forwarded, &proxies)
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(n, _)| *n == name)
        .map(|(_, value)| value.to_owned())
}

fn is_loopback_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map_or(host, |(name, _)| name),
    };
    name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Always 202 for a well-formed address, so the answer never tells who can sign in. The policy check and the code's
/// writes run after the answer: an admitted email does more work than an unknown one, and waiting for it would let
/// the response time tell them apart (audit L12).
async fn start_code(State(state): State<AppState>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Result<Json<SignInStart>, JsonRejection>) -> ApiResult<StatusCode> {
    let Json(body) = body?;
    let email = checked_email(&body.email).ok_or_else(crate::auth::not_an_email)?;
    let client = state.client(peer, &headers);
    let known = state.known_browser(&headers, &email);
    state.limits.codes.allow(&client, known.as_deref(), &email, state.now()).map_err(ApiFail::limited)?;
    let auth = state.auth.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = auth.start_sign_in(&email) {
            tracing::warn!(error = ?e, "sign-in code not queued");
        }
    });
    Ok(StatusCode::ACCEPTED)
}

async fn verify_code(State(state): State<AppState>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Result<Json<SignInVerify>, JsonRejection>) -> ApiResult<Response> {
    let Json(body) = body?;
    let email = checked_email(&body.email).ok_or_else(crate::auth::not_an_email)?;
    let client = state.client(peer, &headers);
    let known = state.known_browser(&headers, &email);
    state.limits.checks.allow(&client, known.as_deref(), &email, state.now()).map_err(ApiFail::limited)?;
    let auth = state.auth.clone();
    let (value, principal) = blocking(move || {
        let value = match &known {
            Some(browser) => auth.verify_known(&email, &body.code, browser, &client)?,
            None => auth.verify(&email, &body.code, &client)?,
        };
        let principal = auth.resolve_session(&value)?;
        Ok((value, principal))
    })
    .await?;
    let session = state.session_cookie(&headers, &value, SESSION_TTL_MS / 1000);
    let known = state.known_cookie(&headers, &principal.account.email)?;
    Ok((AppendHeaders([(header::SET_COOKIE, session), (header::SET_COOKIE, known)]), Json(principal.account)).into_response())
}

/// A push body's rejection in fixed words: the parser's own can quote a token or a handle back.
fn push_body<T>(body: Result<Json<T>, JsonRejection>) -> ApiResult<T> {
    match body {
        Ok(Json(body)) => Ok(body),
        Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => Err(ApiFail::new(StatusCode::PAYLOAD_TOO_LARGE, "the body is over 4 KB")),
        Err(_) => Err(ApiFail::new(StatusCode::BAD_REQUEST, "the body is not the JSON this route takes")),
    }
}

impl From<Unavailable> for ApiFail {
    fn from(_: Unavailable) -> Self {
        ApiFail::new(StatusCode::SERVICE_UNAVAILABLE, "push is not set up on this server for this environment")
    }
}

impl From<SendError> for ApiFail {
    fn from(e: SendError) -> Self {
        match e {
            SendError::Gone => ApiFail::new(StatusCode::GONE, "Apple says this device token is gone"),
            SendError::Failed => ApiFail::new(StatusCode::BAD_GATEWAY, "Apple refused the notification or cannot be reached"),
        }
    }
}

impl AppState {
    fn push_limit(&self, limiter: &Limiter, key: &str) -> ApiResult<()> {
        limiter.allow(key, self.relay.now()).map_err(ApiFail::limited)
    }
}

async fn push_register(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<PushRegister>, JsonRejection>,
) -> ApiResult<Json<PushRegistered>> {
    state.push_limit(&state.limits.push_registers_per_ip, &state.client(peer, &headers))?;
    let body = push_body(body)?;
    let push = state.config.borrow().push.clone().ok_or(Unavailable)?;
    let token = push::parse_token(&body.token).ok_or_else(|| ApiFail::new(StatusCode::BAD_REQUEST, "token is not an APNs device token in hex"))?;
    state.relay.signer(&push, body.environment)?;
    let device = Device { token, topic: push.topic, environment: body.environment };
    let handle = state.relay.seal(&device).map_err(AuthError::Internal)?;
    Ok(Json(PushRegistered { handle }))
}

async fn push_send(State(state): State<AppState>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Result<Json<PushSend>, JsonRejection>) -> ApiResult<Json<PushSent>> {
    state.push_limit(&state.limits.push_sends_per_ip, &state.client(peer, &headers))?;
    let body = push_body(body)?;
    let push = state.config.borrow().push.clone().ok_or(Unavailable)?;
    let notification = Notification::new(&body.note, &body.collapse_id, body.badge).map_err(|why| ApiFail::new(StatusCode::BAD_REQUEST, why))?;
    let device = state.relay.open(&body.handle).ok_or_else(|| ApiFail::new(StatusCode::UNPROCESSABLE_ENTITY, "handle is not one this server made"))?;
    state.push_limit(&state.limits.push_sends_per_device, &device.limit_key())?;
    let signer = state.relay.signer(&push, device.environment)?;
    state.relay.send(&signer, &device, &notification).await?;
    Ok(Json(PushSent { sent: true }))
}

/// Ends the browser's session, if it has one, and clears the cookie either way.
async fn sign_out(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Response> {
    if let Some(value) = state.session_value(&headers) {
        let auth = state.auth.clone();
        blocking(move || auth.sign_out(&value)).await?;
    }
    let cookie = state.session_cookie(&headers, "", 0);
    Ok(([(header::SET_COOKIE, cookie)], StatusCode::NO_CONTENT).into_response())
}

/// Ends every other browser session of the account, from a signed-in browser only.
async fn sign_out_others(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<serde_json::Value>> {
    let principal = state.session_principal(&headers).await?;
    let Credential::Session(keep) = principal.credential else {
        return Err(ApiFail::new(StatusCode::FORBIDDEN, "sign in on the web to do this: a token cannot"));
    };
    let auth = state.auth.clone();
    let ended = blocking(move || auth.sign_out_others(&principal.account.id, &keep)).await?;
    Ok(Json(serde_json::json!({ "ended": ended })))
}

/// The caller's account. For a browser it also renews the cookie, so a session in use keeps living past the
/// 30 days its first cookie had.
async fn me(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Response> {
    let principal = state.principal(&headers).await?;
    let email = principal.account.email.clone();
    let mut response = Json(principal.account).into_response();
    if principal.via == Via::Session
        && let Some(value) = state.session_value(&headers)
    {
        let cookie = state.session_cookie(&headers, &value, SESSION_TTL_MS / 1000);
        response.headers_mut().append(header::SET_COOKIE, cookie);
        if state.known_browser(&headers, &email).is_none() {
            response.headers_mut().append(header::SET_COOKIE, state.known_cookie(&headers, &email)?);
        }
    }
    Ok(response)
}

async fn update_me(State(state): State<AppState>, headers: HeaderMap, body: Result<Json<AccountUpdate>, JsonRejection>) -> ApiResult<Json<Account>> {
    let Json(body) = body?;
    let principal = state.session_principal(&headers).await?;
    let name = body.display_name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    if let Some(name) = &name {
        if name.chars().count() > MAX_DISPLAY_NAME {
            return Err(ApiFail::new(StatusCode::BAD_REQUEST, format!("a display name is at most {MAX_DISPLAY_NAME} characters")));
        }
        if name.chars().any(char::is_control) || documents::has_bidi_control(name) {
            return Err(ApiFail::new(StatusCode::BAD_REQUEST, "a display name is one line of text, with no bidi control characters"));
        }
    }
    let store = state.store.clone();
    let id = principal.account.id;
    let account = blocking(move || Ok(store.set_display_name(&id, name.as_deref())?)).await?.ok_or_else(|| ApiFail::new(StatusCode::UNAUTHORIZED, "not signed in"))?;
    Ok(Json(account))
}

async fn list_tokens(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Vec<ApiToken>>> {
    let principal = state.principal(&headers).await?;
    if principal.via != Via::Session {
        return Err(ApiFail::new(StatusCode::FORBIDDEN, "sign in on the web to do this: a token cannot"));
    }
    let auth = state.auth.clone();
    Ok(Json(blocking(move || auth.tokens(&principal.account.id)).await?))
}

async fn create_token(State(state): State<AppState>, headers: HeaderMap, body: Result<Json<TokenCreate>, JsonRejection>) -> ApiResult<(StatusCode, Json<TokenCreated>)> {
    let Json(body) = body?;
    let principal = state.session_principal(&headers).await?;
    let scope = Scope::parse(&body.scope).ok_or_else(|| ApiFail::new(StatusCode::BAD_REQUEST, "scope is read or push"))?;
    let auth = state.auth.clone();
    let (secret, token) = blocking(move || auth.mint_token(&principal.account.id, &body.name, scope, &body.expires_in)).await?;
    Ok((StatusCode::CREATED, Json(TokenCreated { secret, token })))
}

async fn revoke_token(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let principal = state.session_principal(&headers).await?;
    let auth = state.auth.clone();
    blocking(move || auth.revoke_token(&principal.account.id, &id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A token revokes itself, so a hub that signs out leaves no working copy behind. Any scope may: it gives up only its own
/// rights. A browser session has no token of its own to revoke here.
async fn revoke_own_token(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<StatusCode> {
    let principal = state.principal(&headers).await?;
    let Credential::Token(id) = principal.credential else {
        return Err(ApiFail::new(StatusCode::BAD_REQUEST, "only a token revokes itself: revoke tokens by id on the account page"));
    };
    let auth = state.auth.clone();
    blocking(move || auth.revoke_token(&principal.account.id, &id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn push_document(State(state): State<AppState>, headers: HeaderMap, body: Result<Json<DocumentPush>, JsonRejection>) -> ApiResult<Response> {
    let principal = state.principal(&headers).await?;
    principal.require(Scope::Push)?;
    let Json(push) = body?;
    state.limit(&state.limits.pushes_per_account, &principal.account.id)?;
    documents::check(&push)?;
    let store = state.store.clone();
    let account = principal.account.id.clone();
    let quota = state.config.borrow().quota;
    let pushed = blocking(move || store.push_document(&principal.account.id, &push, &quota)).await?;
    if pushed.changed {
        state.live.send(&pushed.document.id, Change::Document);
    }
    if pushed.threads_moved {
        state.live.send(&pushed.document.id, Change::Threads);
    }
    let status = if pushed.created { StatusCode::CREATED } else { StatusCode::OK };
    let body = DocumentPushed { document: pushed.document, account, changed: pushed.changed };
    Ok((status, Json(body)).into_response())
}

/// `?limit=&after=` on a listing. Each listing has its own default and ceiling.
#[derive(serde::Deserialize)]
struct PageParams {
    limit: Option<usize>,
    after: Option<String>,
}

impl PageParams {
    fn at(self, default: usize, max: usize) -> PageAt {
        PageAt { limit: self.limit.unwrap_or(default).clamp(1, max), after: self.after.filter(|a| !a.is_empty()) }
    }
}

type PageQuery = Result<Query<PageParams>, axum::extract::rejection::QueryRejection>;

fn page_at(params: PageQuery, default: usize, max: usize) -> ApiResult<PageAt> {
    let Query(params) = params.map_err(|e| ApiFail::new(StatusCode::BAD_REQUEST, e.body_text()))?;
    Ok(params.at(default, max))
}

/// `?machine=&project=&path=` on a listing or a search: each narrows it. An empty value does not narrow.
#[derive(serde::Deserialize)]
struct SourceParams {
    machine: Option<String>,
    project: Option<String>,
    path: Option<String>,
}

impl SourceParams {
    fn filter(self) -> SourceFilter {
        SourceFilter { machine: self.machine.filter(|m| !m.is_empty()), project: self.project.filter(|p| !p.is_empty()), path: self.path.filter(|p| !p.is_empty()) }
    }
}

type SourceQuery = Result<Query<SourceParams>, axum::extract::rejection::QueryRejection>;

fn source_filter(params: SourceQuery) -> ApiResult<SourceFilter> {
    let Query(params) = params.map_err(|e| ApiFail::new(StatusCode::BAD_REQUEST, e.body_text()))?;
    Ok(params.filter())
}

const DOCUMENTS_PAGE: (usize, usize) = (100, 200);
const PROJECTS_PAGE: (usize, usize) = (100, 200);
const SHARES_PAGE: (usize, usize) = (100, 200);
const THREADS_PAGE: (usize, usize) = (50, 100);

async fn list_documents(State(state): State<AppState>, headers: HeaderMap, params: PageQuery, source: SourceQuery) -> ApiResult<Json<DocumentList>> {
    let principal = state.principal(&headers).await?;
    let page = page_at(params, DOCUMENTS_PAGE.0, DOCUMENTS_PAGE.1)?;
    let filter = source_filter(source)?;
    let store = state.store.clone();
    let now = state.now();
    let listed = blocking(move || store.listed_documents(&principal.account.id, &filter, now, &page)).await?;
    Ok(Json(DocumentList { documents: listed.items, next: listed.next }))
}

async fn list_projects(State(state): State<AppState>, headers: HeaderMap, params: PageQuery) -> ApiResult<Json<ProjectList>> {
    let principal = state.principal(&headers).await?;
    let page = page_at(params, PROJECTS_PAGE.0, PROJECTS_PAGE.1)?;
    let store = state.store.clone();
    let now = state.now();
    let listed = blocking(move || store.projects(&principal.account.id, now, &page)).await?;
    Ok(Json(ProjectList { projects: listed.items, next: listed.next }))
}

/// Another account's document answers like a missing one, so an id says nothing about who owns it.
async fn get_document(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let principal = state.principal(&headers).await?;
    let store = state.store.clone();
    let account_id = principal.account.id.clone();
    let body = blocking(move || Ok(store.document(&account_id, &id)?)).await?;
    let Some(mut body) = body else {
        return Err(AuthError::NotFound("no such document".into()).into());
    };
    if body.document.kind == DocumentKind::Html {
        body.frame_url =
            state.frame_url(FrameFor::Owner { account_id: principal.account.id.clone(), document_id: body.document.id.clone(), credential: principal.credential.clone() }, &body.document.sha256);
    }
    let mut response = Json(body).into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn share_document(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>, body: Result<Json<ShareCreate>, JsonRejection>) -> ApiResult<Response> {
    let principal = state.principal(&headers).await?;
    principal.require(Scope::Push)?;
    let Json(body) = body?;
    state.limit(&state.limits.writes_per_account, &principal.account.id)?;
    let now = state.now();
    let expires_at = shares::expiry(&body.expires_in, now)?;
    let store = state.store.clone();
    let shared = blocking(move || Ok(store.share_document(&principal.account.id, &id, expires_at, now)?)).await?;
    let Some((share, created)) = shared else {
        return Err(AuthError::NotFound("no such document".into()).into());
    };
    let status = if created { StatusCode::CREATED } else { StatusCode::OK };
    Ok((status, Json(share)).into_response())
}

async fn unshare_document(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let principal = state.principal(&headers).await?;
    principal.require(Scope::Push)?;
    state.limit(&state.limits.writes_per_account, &principal.account.id)?;
    let store = state.store.clone();
    let document_id = id.clone();
    let owned = blocking(move || Ok(store.unshare_document(&principal.account.id, &id)?)).await?;
    if !owned {
        return Err(AuthError::NotFound("no such document".into()).into());
    }
    state.live.send(&document_id, Change::Unshared);
    Ok(StatusCode::NO_CONTENT)
}

/// Removes the document from the cloud: its link, threads, comments and search row go with it, and every open
/// stream on it closes. The file on the machine that pushed it stays; the next push uploads it again. Another
/// account's id answers 404, as a missing one does.
async fn delete_document(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let principal = state.principal(&headers).await?;
    principal.require(Scope::Push)?;
    state.limit(&state.limits.writes_per_account, &principal.account.id)?;
    let store = state.store.clone();
    let document_id = id.clone();
    let deleted = blocking(move || Ok(store.delete_document(&principal.account.id, &id)?)).await?;
    if !deleted {
        return Err(AuthError::NotFound("no such document".into()).into());
    }
    state.live.send(&document_id, Change::Deleted);
    Ok(StatusCode::NO_CONTENT)
}

async fn list_shares(State(state): State<AppState>, headers: HeaderMap, params: PageQuery) -> ApiResult<Json<ShareList>> {
    let principal = state.principal(&headers).await?;
    let page = page_at(params, SHARES_PAGE.0, SHARES_PAGE.1)?;
    let store = state.store.clone();
    let now = state.now();
    let listed = blocking(move || store.shares(&principal.account.id, now, &page)).await?;
    Ok(Json(ShareList { shares: listed.items, next: listed.next }))
}

#[derive(serde::Deserialize)]
struct SearchParams {
    #[serde(default)]
    q: String,
    limit: Option<usize>,
}

/// A read token may search: it may read every document it finds anyway.
async fn search(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    params: Result<Query<SearchParams>, axum::extract::rejection::QueryRejection>,
    source: SourceQuery,
) -> ApiResult<Response> {
    state.limit(&state.limits.reads_per_client, &state.client(peer, &headers))?;
    let principal = state.principal(&headers).await?;
    state.limit(&state.limits.searches_per_account, &principal.account.id)?;
    let Query(params) = params.map_err(|e| ApiFail::new(StatusCode::BAD_REQUEST, e.body_text()))?;
    if params.q.len() > MAX_QUERY {
        return Err(ApiFail::new(StatusCode::BAD_REQUEST, format!("q is at most {MAX_QUERY} bytes")));
    }
    let filter = source_filter(source)?;
    let store = state.store.clone();
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT);
    let hits: Vec<SearchHit> = blocking(move || Ok(store.search(&principal.account.id, &params.q, &filter, limit)?)).await?;
    let mut response = Json(hits).into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// No sign-in. A slug nobody made, an expired or revoked link, and a link whose owner no policy admits any more
/// all give the same 404, so the answer never tells a guesser which slugs once existed.
async fn public_document(State(state): State<AppState>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, Path(slug): Path<String>) -> ApiResult<Json<SharedDocument>> {
    state.limit(&state.limits.reads_per_client, &state.client(peer, &headers))?;
    let store = state.store.clone();
    let auth = state.auth.clone();
    let now = state.now();
    let link = slug.clone();
    let read = blocking(move || {
        let Some(read) = store.shared_document(&link, now)? else {
            return Ok(None);
        };
        Ok(auth.admits_owner(&read.account_id)?.map(|_| read.document))
    })
    .await?;
    let mut document = read.ok_or_else(|| ApiFail::new(StatusCode::NOT_FOUND, shares::NOT_FOUND))?;
    if document.kind == DocumentKind::Html {
        document.frame_url = state.frame_url(FrameFor::Link { slug }, &document.sha256);
    }
    Ok(Json(document))
}

/// The document a thread route names: by id for its owner, or by slug for anyone the link reaches. A link that does
/// not open answers like every other dead link.
async fn thread_doc(state: &AppState, route: &MatchedPath, doc: String, principal: Option<&Principal>) -> ApiResult<Doc> {
    let store = state.store.clone();
    if route.as_str().starts_with("/api/v1/public/") {
        let auth = state.auth.clone();
        let now = state.now();
        let found = blocking(move || {
            let Some(found) = store.shared_doc(&doc, now)? else {
                return Ok(None);
            };
            Ok(auth.admits_owner(&found.owner_id)?.map(|_| found))
        })
        .await?;
        return found.ok_or_else(|| ApiFail::new(StatusCode::NOT_FOUND, shares::NOT_FOUND));
    }
    let principal = principal.ok_or_else(|| ApiFail::new(StatusCode::UNAUTHORIZED, "not signed in"))?;
    let account = principal.account.id.clone();
    blocking(move || Ok(store.owned_doc(&account, &doc)?)).await?.ok_or_else(|| AuthError::NotFound("no such document".into()).into())
}

/// A comment writer: signed in with push scope, within the comment budget, on a document it can reach.
async fn thread_writer(state: &AppState, headers: &HeaderMap, route: &MatchedPath, doc: String) -> ApiResult<(Doc, Actor)> {
    let principal = state.principal(headers).await?;
    let actor = Actor::writer(&principal)?;
    state.limit(&state.limits.comments_per_account, &actor.account_id)?;
    let doc = thread_doc(state, route, doc, Some(&principal)).await?;
    Ok((doc, actor))
}

/// How often a stream checks that its caller still reaches the document: a link that expires or an owner who is
/// locked out ends it within this long.
const STREAM_RECHECK: std::time::Duration = std::time::Duration::from_secs(30);

/// A stream of signals for one document: `hello` first, then `threads` or `document` when one changed, and `closed`
/// when the link went, access ended or the server stops. Each names what to read again; none carries data.
async fn document_events(State(state): State<AppState>, headers: HeaderMap, ConnectInfo(peer): ConnectInfo<SocketAddr>, route: MatchedPath, Path(doc): Path<String>) -> ApiResult<Response> {
    use axum::response::sse::{Event, KeepAlive, Sse};

    state.limit(&state.limits.reads_per_client, &state.client(peer, &headers))?;
    let principal = state.principal(&headers).await.ok();
    let reached = thread_doc(&state, &route, doc.clone(), principal.as_ref()).await?;
    let key = match &principal {
        Some(p) => p.account.id.clone(),
        None => state.client(peer, &headers),
    };
    let mut feed = state.live.subscribe(&key, &reached.document_id).ok_or_else(|| ApiFail::limited(30))?;
    let link = route.as_str().starts_with("/api/v1/public/");
    let signal = |name: &str| Event::default().event(name).data("{}");
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Event>(8);
    tokio::spawn(async move {
        if tx.send(signal("hello")).await.is_err() {
            return;
        }
        let start = tokio::time::Instant::now() + STREAM_RECHECK;
        let mut recheck = tokio::time::interval_at(start, STREAM_RECHECK);
        loop {
            let changes = tokio::select! {
                _ = tx.closed() => return,
                changes = feed.next() => changes,
                _ = recheck.tick() => {
                    let principal = state.principal(&headers).await.ok();
                    let still = thread_doc(&state, &route, doc.clone(), principal.as_ref()).await;
                    if still.is_ok() { continue } else { None }
                }
            };
            let Some(changes) = changes else {
                let _ = tx.send(signal("closed")).await;
                return;
            };
            for change in changes {
                let name = match change {
                    Change::Threads => "threads",
                    Change::Document => "document",
                    Change::Unshared if link => "closed",
                    Change::Unshared => continue,
                    Change::Deleted => "closed",
                };
                if tx.send(signal(name)).await.is_err() || name == "closed" {
                    return;
                }
            }
        }
    });
    let events = futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx).map(|e| e.map(Ok::<_, std::convert::Infallible>)));
    let mut response = Sse::new(events).keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(25))).into_response();
    // A buffering proxy would hold the signals back until the stream ends.
    response.headers_mut().insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}

/// A link's readers need not sign in; the owner path needs a caller. A signed-in reader whose session went stale
/// still reads a link, as anyone would.
async fn list_threads(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    route: MatchedPath,
    Path(doc): Path<String>,
    params: PageQuery,
) -> ApiResult<Json<ThreadList>> {
    state.limit(&state.limits.reads_per_client, &state.client(peer, &headers))?;
    let page = page_at(params, THREADS_PAGE.0, THREADS_PAGE.1)?;
    let principal = state.principal(&headers).await.ok();
    let doc = thread_doc(&state, &route, doc, principal.as_ref()).await?;
    let viewer = principal.as_ref().map(|p| Viewer { account: Some(p.account.id.clone()), is_owner: p.account.id == doc.owner_id, can_comment: p.require(Scope::Push).is_ok() }).unwrap_or_default();
    let store = state.store.clone();
    let readers = match principal {
        Some(_) => Readers::SignedIn,
        None => Readers::Anonymous { owner_id: doc.owner_id.clone(), document_id: doc.document_id.clone() },
    };
    let document_id = doc.document_id.clone();
    let listed = blocking(move || store.threads(&document_id, &readers, &page)).await?;
    Ok(Json(ThreadList { document_sha256: doc.sha256, viewer, threads: listed.items, next: listed.next }))
}

async fn create_thread(
    State(state): State<AppState>,
    headers: HeaderMap,
    route: MatchedPath,
    Path(doc): Path<String>,
    body: Result<Json<ThreadCreate>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Thread>)> {
    let Json(body) = body?;
    let (doc, actor) = thread_writer(&state, &headers, &route, doc).await?;
    let actor = actor.badged(body.agent.as_deref(), body.person)?;
    let store = state.store.clone();
    let now = state.now();
    let document_id = doc.document_id.clone();
    let thread = blocking(move || store.create_thread(&doc, &actor, &body, now)).await?;
    state.live.send(&document_id, Change::Threads);
    Ok((StatusCode::CREATED, Json(thread)))
}

async fn reply_thread(
    State(state): State<AppState>,
    headers: HeaderMap,
    route: MatchedPath,
    Path((doc, thread)): Path<(String, String)>,
    body: Result<Json<CommentBody>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Comment>)> {
    let Json(body) = body?;
    let (doc, actor) = thread_writer(&state, &headers, &route, doc).await?;
    let actor = actor.badged(body.agent.as_deref(), body.person)?;
    let store = state.store.clone();
    let now = state.now();
    let document_id = doc.document_id.clone();
    let comment = blocking(move || store.reply(&doc, &thread, &actor, &body.body, now)).await?;
    state.live.send(&document_id, Change::Threads);
    Ok((StatusCode::CREATED, Json(comment)))
}

async fn resolve_thread(
    State(state): State<AppState>,
    headers: HeaderMap,
    route: MatchedPath,
    Path((doc, thread)): Path<(String, String)>,
    body: Result<Json<ThreadUpdate>, JsonRejection>,
) -> ApiResult<Json<Thread>> {
    let Json(body) = body?;
    let (doc, actor) = thread_writer(&state, &headers, &route, doc).await?;
    let actor = actor.badged(body.agent.as_deref(), body.person)?;
    let store = state.store.clone();
    let now = state.now();
    let document_id = doc.document_id.clone();
    let thread = blocking(move || store.set_resolved(&doc, &thread, &actor, body.resolved, now)).await?;
    state.live.send(&document_id, Change::Threads);
    Ok(Json(thread))
}

async fn edit_comment(
    State(state): State<AppState>,
    headers: HeaderMap,
    route: MatchedPath,
    Path((doc, comment)): Path<(String, String)>,
    body: Result<Json<CommentBody>, JsonRejection>,
) -> ApiResult<Json<Comment>> {
    let Json(body) = body?;
    let (doc, actor) = thread_writer(&state, &headers, &route, doc).await?;
    let store = state.store.clone();
    let now = state.now();
    let document_id = doc.document_id.clone();
    let comment = blocking(move || store.edit_comment(&doc, &comment, &actor, &body.body, now)).await?;
    state.live.send(&document_id, Change::Threads);
    Ok(Json(comment))
}

async fn delete_comment(State(state): State<AppState>, headers: HeaderMap, route: MatchedPath, Path((doc, comment)): Path<(String, String)>) -> ApiResult<StatusCode> {
    let (doc, actor) = thread_writer(&state, &headers, &route, doc).await?;
    let store = state.store.clone();
    let now = state.now();
    let document_id = doc.document_id.clone();
    blocking(move || store.delete_comment(&doc, &comment, &actor, now)).await?;
    state.live.send(&document_id, Change::Threads);
    Ok(StatusCode::NO_CONTENT)
}

async fn healthz(State(state): State<AppState>) -> Response {
    let store = state.store.clone();
    let failure = match tokio::task::spawn_blocking(move || store.check()).await {
        Ok(Ok(())) => return Json(Health { ok: true }).into_response(),
        Ok(Err(e)) => format!("database: {e:#}"),
        Err(e) => e.to_string(),
    };
    tracing::error!(error = %failure, "health check failed");
    (StatusCode::SERVICE_UNAVAILABLE, Json(Health { ok: false })).into_response()
}

async fn version() -> Json<Version> {
    Json(Version { name: "ktrlr-cloud".into(), version: env!("CARGO_PKG_VERSION").into(), schema: store::schema_version() })
}

async fn api_not_found() -> Response {
    fail(StatusCode::NOT_FOUND, "no such API route".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_trace_log_never_holds_a_frame_token() {
        assert_eq!(super::logged_path("/raw/eyJhIjoxfQ.bWFj"), "/raw/<token>");
        assert_eq!(super::logged_path("/api/v1/me"), "/api/v1/me");
        assert_eq!(super::logged_path("/s/k3Jq9xZ2"), "/s/<slug>");
        assert_eq!(super::logged_path("/api/v1/public/k3Jq9xZ2"), "/api/v1/public/<slug>");
        assert_eq!(super::logged_path("/api/v1/public/k3Jq9xZ2/threads/t1"), "/api/v1/public/<slug>/threads/t1");
    }

    use super::{SignInLimits, is_loopback_host};

    const ADA: &str = "ada@example.com";
    const MINUTE: i64 = 60 * 1000;

    #[test]
    fn any_number_of_marks_gets_the_known_budget_and_the_strangers_one_and_no_more() {
        for (limits, each, both) in [(SignInLimits::codes(), 3, 20), (SignInLimits::checks(), 10, 100)] {
            let asked = (0..40).flat_map(|mark| (0..each).map(move |_| mark));
            let taken = asked.filter(|mark| limits.allow(&format!("6.6.6.{mark}"), Some(&format!("mark{mark}")), ADA, 0).is_ok()).count();
            assert_eq!(taken, both);
        }
    }

    #[test]
    fn one_address_gets_ten_codes_and_thirty_checks_whatever_the_emails() {
        for (limits, per_ip) in [(SignInLimits::codes(), 10), (SignInLimits::checks(), 30)] {
            let taken = (0..40).filter(|n| limits.allow("6.6.6.6", None, &format!("person{n}@example.com"), 0).is_ok()).count();
            assert_eq!(taken, per_ip);
        }
    }

    #[test]
    fn a_known_browser_that_is_refused_hears_the_shorter_of_its_two_waits() {
        const LAPTOP: Option<&str> = Some("laptop");
        for (first, second) in [(LAPTOP, None), (None, LAPTOP)] {
            let codes = std::iter::repeat_with(SignInLimits::codes)
                .find(|codes| !codes.per_client_email.share_a_bucket(&format!("browser laptop {ADA}"), &format!("9.9.9.9 {ADA}")))
                .expect("two keys seldom share a bucket");
            for (known, now) in [(first, 0), (second, 19 * MINUTE)] {
                for _ in 0..3 {
                    assert_eq!(codes.allow("9.9.9.9", known, ADA, now), Ok(()));
                }
            }
            let wait = codes.allow("9.9.9.9", LAPTOP, ADA, 19 * MINUTE + MINUTE / 2).unwrap_err();
            assert!((30..=31).contains(&wait), "{first:?} spent its codes first and gets one at minute 20, in 30 seconds: {wait}");
            assert_eq!(codes.allow("9.9.9.9", LAPTOP, ADA, 20 * MINUTE + 1000), Ok(()));
        }
    }

    #[test]
    fn loopback_hosts() {
        for host in ["localhost", "localhost:8080", "127.0.0.1:9", "[::1]:80", "[::1]"] {
            assert!(is_loopback_host(host), "{host}");
        }
        for host in ["cloud.example.com", "10.0.0.1:80", "localhost.evil.com", "[fd00::1]:80"] {
            assert!(!is_loopback_host(host), "{host}");
        }
    }
}
