//! The usercontent origin: where shared HTML documents run, apart from the app.
//!
//! An HTML document is someone's page with someone's scripts. It must never run on the app's origin, where a script
//! could read the session cookie or call the API as the reader. So it is served from `usercontent_url`, a second
//! registrable domain, and only into `<iframe sandbox="allow-scripts">` on the app: the CSP `sandbox` header gives
//! it an opaque origin with no cookies or storage, and `connect-src 'none'` and friends keep it off the network.
//!
//! The frame cannot carry the app's cookie (another site), so the app hands out a frame URL that is its own proof:
//! a token signed with this server's key that names one version of one document and expires. The usercontent host
//! answers that route and nothing else; the app host never answers it.

use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ktrlr_cloud_proto::DocumentKind;
use sha2::{Digest, Sha256};

use crate::auth::Credential;
use crate::config::{Config, origin_host};
use crate::http::AppState;

/// The key file in the data folder. Losing it only makes open frames reload with fresh URLs.
pub const KEY_FILE: &str = "usercontent.key";
/// The shared pages: `/raw/<token>`.
pub const RAW_PREFIX: &str = "/raw/";
/// The comment bridge every shared page loads. The only other path the usercontent host serves.
pub const BRIDGE_PATH: &str = "/bridge.js";
/// `cloud-bridge.js` first, so comments.js finds its transport when it starts.
const BRIDGE: &str = concat!(
    include_str!("../../../web/page-comments/cloud-bridge.js"),
    "\n",
    include_str!("../../../web/page-comments/comments.js"),
);

/// The bridge's URL names its content, so a browser may keep it until a server with another bridge sends a new one.
fn bridge_version() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| encode_hex(&Sha256::digest(BRIDGE)[..6]))
}
/// How long a frame URL works. Each one names a single version, and every load checks again what let it out: the
/// share for a link's frame, the owner's session or token for an owner's (audit M3). So this only bounds how long an
/// open page can reload its frame without asking the app again.
pub const FRAME_TTL_MS: i64 = 12 * 60 * 60 * 1000;

/// Signs frame tokens. Cloning shares the key.
#[derive(Clone)]
pub struct FrameKey(Arc<[u8; 32]>);

impl FrameKey {
    /// Reads `<data>/usercontent.key`, or makes it (mode 0600) on the first start.
    pub fn load_or_create(data: &Path) -> anyhow::Result<FrameKey> {
        Ok(FrameKey(Arc::new(load_or_create_key(data, KEY_FILE)?)))
    }

    #[cfg(test)]
    fn fixed(byte: u8) -> FrameKey {
        FrameKey(Arc::new([byte; 32]))
    }

    pub fn sign(&self, frame: &Frame) -> String {
        let payload = URL_SAFE_NO_PAD.encode(frame.encode());
        let mac = URL_SAFE_NO_PAD.encode(hmac_sha256(&self.0[..], payload.as_bytes()));
        format!("{payload}.{mac}")
    }

    /// The frame a token names, if this key signed it and it has not expired.
    pub fn verify(&self, token: &str, now: i64) -> Option<Frame> {
        let (payload, mac) = token.split_once('.')?;
        let mac = URL_SAFE_NO_PAD.decode(mac).ok()?;
        let want = hmac_sha256(&self.0[..], payload.as_bytes());
        if !constant_time_eq(&mac, &want) {
            return None;
        }
        let frame = Frame::decode(&URL_SAFE_NO_PAD.decode(payload).ok()?)?;
        (frame.expires_at > now).then_some(frame)
    }
}

/// What a frame URL opens: one version of a document, reached as its owner or through a share link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub via: FrameFor,
    pub sha256: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameFor {
    /// The owner's own document, by its id. It works while the session or token that asked for it does, so a
    /// copied URL stops when its owner signs out or revokes the token.
    Owner {
        account_id: String,
        document_id: String,
        credential: Credential,
    },
    /// A share link's document, by its slug: checked again on every load, so a revoked link stops at once.
    Link { slug: String },
}

impl Frame {
    fn encode(&self) -> Vec<u8> {
        let (kind, a, b, c) = match &self.via {
            FrameFor::Owner {
                account_id,
                document_id,
                credential: Credential::Session(id),
            } => ("os", account_id.as_str(), document_id.as_str(), id.as_str()),
            FrameFor::Owner {
                account_id,
                document_id,
                credential: Credential::Token(id),
            } => ("ot", account_id.as_str(), document_id.as_str(), id.as_str()),
            FrameFor::Link { slug } => ("l", slug.as_str(), "", ""),
        };
        format!(
            "{kind}\n{a}\n{b}\n{c}\n{}\n{}",
            self.sha256, self.expires_at
        )
        .into_bytes()
    }

    fn decode(bytes: &[u8]) -> Option<Frame> {
        let text = std::str::from_utf8(bytes).ok()?;
        let fields: Vec<&str> = text.split('\n').collect();
        let [kind, a, b, c, sha256, expires_at] = fields[..] else {
            return None;
        };
        let owner = |credential| FrameFor::Owner {
            account_id: a.into(),
            document_id: b.into(),
            credential,
        };
        let via = match kind {
            "os" => owner(Credential::Session(c.into())),
            "ot" => owner(Credential::Token(c.into())),
            "l" if b.is_empty() && c.is_empty() => FrameFor::Link { slug: a.into() },
            _ => return None,
        };
        Some(Frame {
            via,
            sha256: sha256.into(),
            expires_at: expires_at.parse().ok()?,
        })
    }
}

/// The URL the app's reader frames for an HTML document, or None when the server has no usercontent origin.
pub fn frame_url(
    config: &Config,
    key: &FrameKey,
    via: FrameFor,
    sha256: &str,
    now: i64,
) -> Option<String> {
    let origin = config.usercontent_url.as_deref()?.trim_end_matches('/');
    let token = key.sign(&Frame {
        via,
        sha256: sha256.into(),
        expires_at: now + FRAME_TTL_MS,
    });
    Some(format!("{origin}{RAW_PREFIX}{token}"))
}

/// Whether a request's `Host` is the usercontent origin's: then only [`serve`] answers it.
pub fn is_usercontent_host(config: &Config, host: Option<&str>) -> bool {
    match (
        config.usercontent_url.as_deref().and_then(origin_host),
        host,
    ) {
        (Some(want), Some(host)) => want.eq_ignore_ascii_case(host),
        _ => false,
    }
}

/// The content CSP. `sandbox allow-scripts` without `allow-same-origin` gives the page an opaque origin: no cookies,
/// no storage, no access to its parent. The page may run its own inline scripts and styles and use data: and blob:
/// media, and nothing else: no fetches, no external scripts, images or fonts, no forms, no frames. The one script it
/// may load is the comment bridge, by its URL: a nonce or a hash for it would make browsers ignore 'unsafe-inline',
/// and the page's own inline scripts would stop. Only the app may frame it.
pub fn content_csp(app_origin: &str, bridge_url: &str) -> String {
    format!(
        "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval' {bridge_url}; \
         style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; \
         connect-src 'none'; form-action 'none'; base-uri 'none'; object-src 'none'; frame-src 'none'; \
         worker-src 'none'; manifest-src 'none'; frame-ancestors {app_origin}"
    )
}

/// Device and browser features a shared page never gets, even where the frame's own policy would allow them.
pub(crate) const PERMISSIONS_POLICY: &str = "accelerometer=(), autoplay=(), camera=(), clipboard-read=(), \
    clipboard-write=(), display-capture=(), encrypted-media=(), fullscreen=(), geolocation=(), gyroscope=(), \
    hid=(), magnetometer=(), microphone=(), midi=(), payment=(), publickey-credentials-get=(), \
    screen-wake-lock=(), serial=(), usb=(), xr-spatial-tracking=()";

/// Answers every request to the usercontent host.
pub async fn serve(state: AppState, request: Request) -> Response {
    let config = state.config.borrow().clone();
    let Some(app_origin) = config
        .public_url
        .as_deref()
        .map(|u| u.trim_end_matches('/').to_owned())
    else {
        // validate() refuses usercontent_url without public_url, so a running server never gets here.
        return refuse(StatusCode::NOT_FOUND, "not found");
    };
    if request.method() != axum::http::Method::GET {
        return refuse(StatusCode::NOT_FOUND, "not found");
    }
    let path = request.uri().path();
    if path == BRIDGE_PATH {
        return bridge();
    }
    let Some(token) = path.strip_prefix(RAW_PREFIX).map(str::to_owned) else {
        return refuse(StatusCode::NOT_FOUND, "not found");
    };
    // validate() made usercontent_url a plain origin.
    let origin = config
        .usercontent_url
        .as_deref()
        .unwrap_or_default()
        .trim_end_matches('/');
    let bridge_url = format!("{origin}{BRIDGE_PATH}");
    // Only a frame may load the page. Opened in a tab it would still be sandboxed by its CSP, but it would look like
    // the app's own page to whoever followed the link.
    let dest = request
        .headers()
        .get("sec-fetch-dest")
        .and_then(|v| v.to_str().ok());
    if !matches!(dest, Some("iframe" | "frame")) {
        return refuse(
            StatusCode::FORBIDDEN,
            "this page opens only inside ktrlr cloud",
        );
    }
    let now = (state.clock)();
    let Some(frame) = state.frames.verify(&token, now) else {
        return refuse(StatusCode::NOT_FOUND, "not found");
    };
    let store = state.store.clone();
    let auth = state.auth.clone();
    let read = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<String>> {
        let (owner, kind, sha256, content) = match &frame.via {
            FrameFor::Owner {
                account_id,
                document_id,
                credential,
            } => {
                if !auth
                    .credential_live(account_id, credential)
                    .map_err(|e| anyhow::anyhow!("{e}"))?
                {
                    return Ok(None);
                }
                let Some(body) = store.document(account_id, document_id)? else {
                    return Ok(None);
                };
                (
                    account_id.clone(),
                    body.document.kind,
                    body.document.sha256,
                    body.content,
                )
            }
            FrameFor::Link { slug } => {
                let Some(read) = store.shared_document(slug, now)? else {
                    return Ok(None);
                };
                (
                    read.account_id,
                    read.document.kind,
                    read.document.sha256,
                    read.document.content,
                )
            }
        };
        if kind != DocumentKind::Html || sha256 != frame.sha256 {
            return Ok(None);
        }
        Ok(auth
            .admits_owner(&owner)
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .map(|_| content))
    })
    .await;
    match read {
        Ok(Ok(Some(content))) => page(&app_origin, &bridge_url, &content),
        Ok(Ok(None)) => refuse(StatusCode::NOT_FOUND, "not found"),
        Ok(Err(e)) => {
            tracing::error!(error = %format!("{e:#}"), "usercontent read failed");
            refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
        }
        Err(e) => {
            tracing::error!(error = %e, "usercontent read failed");
            refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
        }
    }
}

fn page(app_origin: &str, bridge_url: &str, content: &str) -> Response {
    let tag = format!(
        "<script src=\"{bridge_url}?v={}\" data-app-origin=\"{app_origin}\" defer></script>",
        bridge_version()
    );
    let mut response = Response::new(Body::from(with_bridge(content, &tag)));
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    match HeaderValue::from_str(&content_csp(app_origin, bridge_url)) {
        Ok(csp) => h.insert(header::CONTENT_SECURITY_POLICY, csp),
        // public_url passed validation, so this cannot happen; a page without its CSP must never go out.
        Err(_) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    };
    common_headers(h);
    response
}

/// The page with the bridge's tag at the start of its head, or where the head would start: after `<html>` or the
/// doctype, never before the doctype, which would put the page in quirks mode. The stored document is not changed.
fn with_bridge(content: &str, tag: &str) -> String {
    let lower = content.to_ascii_lowercase();
    let after_open = |name: &str| {
        let mut from = 0;
        while let Some(at) = lower[from..].find(name).map(|at| from + at) {
            let next = lower.as_bytes().get(at + name.len());
            if matches!(next, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')) {
                return lower[at..].find('>').map(|gt| at + gt + 1);
            }
            from = at + name.len();
        }
        None
    };
    let at = after_open("<head")
        .or_else(|| after_open("<html"))
        .or_else(|| after_open("<!doctype"))
        .unwrap_or(0);
    format!("{}{tag}{}", &content[..at], &content[at..])
}

/// The bridge script: public and static, the same for every page. The frame loads it as a classic script, which
/// needs no CORS.
fn bridge() -> Response {
    let mut response = Response::new(Body::from(BRIDGE));
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/javascript; charset=utf-8"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'"),
    );
    common_headers(h);
    // Its URL carries the content's hash, so a page always names the bridge its server has.
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    response
}

fn refuse(status: StatusCode, text: &'static str) -> Response {
    let mut response = (status, text).into_response();
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'; frame-ancestors 'none'"),
    );
    common_headers(h);
    response
}

fn common_headers(h: &mut axum::http::HeaderMap) {
    h.insert(
        "permissions-policy",
        HeaderValue::from_static(PERMISSIONS_POLICY),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow"),
    );
}

/// HMAC-SHA256 (RFC 2104), written out to keep the server's dependencies to what it already links.
pub(crate) fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let pad = |byte: u8| block.map(|b| b ^ byte);
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(message)
        .finalize();
    Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize()
        .into()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_hex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Reads the 32-byte key in `<data>/<file>`, or makes one (mode 0600) on the first start.
pub(crate) fn load_or_create_key(data: &Path, file: &str) -> anyhow::Result<[u8; 32]> {
    let path = data.join(file);
    match std::fs::read_to_string(&path) {
        Ok(text) => decode_hex(text.trim())
            .with_context(|| format!("{} is not 64 hex digits", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
            write_private(&path, &format!("{}\n", encode_hex(&bytes)))
                .with_context(|| format!("cannot write {}", path.display()))?;
            Ok(bytes)
        }
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc_4231() {
        // Test case 2.
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            encode_hex(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // Test case 6: a key longer than the block.
        let mac = hmac_sha256(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            encode_hex(&mac),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    fn frame(via: FrameFor) -> Frame {
        Frame {
            via,
            sha256: "ab".repeat(32),
            expires_at: 1_000,
        }
    }

    #[test]
    fn a_token_opens_only_its_own_frame_until_it_expires() {
        let key = FrameKey::fixed(1);
        for via in [
            FrameFor::Owner {
                account_id: "a-1".into(),
                document_id: "d-1".into(),
                credential: Credential::Session("ws-1".into()),
            },
            FrameFor::Owner {
                account_id: "a-1".into(),
                document_id: "d-1".into(),
                credential: Credential::Token("tk-1".into()),
            },
            FrameFor::Link {
                slug: "s1ug".into(),
            },
        ] {
            let frame = frame(via);
            let token = key.sign(&frame);
            assert_eq!(key.verify(&token, 999), Some(frame.clone()));
            assert_eq!(key.verify(&token, 1_000), None, "expired");
            assert_eq!(FrameKey::fixed(2).verify(&token, 0), None, "another key");
            let (payload, mac) = token.split_once('.').unwrap();
            let mut forged = frame.clone();
            forged.expires_at = i64::MAX;
            let forged = URL_SAFE_NO_PAD.encode(forged.encode());
            assert_eq!(key.verify(&format!("{forged}.{mac}"), 0), None, "edited");
            assert_eq!(key.verify(payload, 0), None, "no mac");
        }
        assert_eq!(key.verify("", 0), None);
        assert_eq!(key.verify("..", 0), None);
    }

    #[test]
    fn the_key_is_made_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let made = FrameKey::load_or_create(dir.path()).unwrap();
        let loaded = FrameKey::load_or_create(dir.path()).unwrap();
        assert_eq!(made.0, loaded.0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(dir.path().join(KEY_FILE), "nope").unwrap();
        assert!(FrameKey::load_or_create(dir.path()).is_err());
    }

    #[test]
    fn the_content_policy_sandboxes_and_cuts_the_network() {
        let csp = content_csp("https://cloud.example.com", "https://uc.example/bridge.js");
        for part in [
            "sandbox allow-scripts;",
            "default-src 'none'",
            "connect-src 'none'",
            "form-action 'none'",
            "base-uri 'none'",
            "object-src 'none'",
            "frame-ancestors https://cloud.example.com",
            "script-src 'unsafe-inline' 'unsafe-eval' https://uc.example/bridge.js;",
        ] {
            assert!(csp.contains(part), "{part} missing from {csp}");
        }
        assert!(!csp.contains("allow-same-origin"));
        assert!(!csp.contains("nonce-") && !csp.contains("sha256-"));
    }

    #[test]
    fn the_bridge_goes_at_the_start_of_the_head_and_never_before_the_doctype() {
        let tag = "<script x></script>";
        for (page, want) in [
            (
                "<!DOCTYPE html><html lang=en><HEAD><title>t</title></head>",
                "<!DOCTYPE html><html lang=en><HEAD><script x></script><title>t</title></head>",
            ),
            (
                "<!doctype html>\n<html><body>hi</body></html>",
                "<!doctype html>\n<html><script x></script><body>hi</body></html>",
            ),
            (
                "<!doctype html><p>no html or head</p>",
                "<!doctype html><script x></script><p>no html or head</p>",
            ),
            ("<p>bare</p>", "<script x></script><p>bare</p>"),
            (
                "<!doctype html><header>not a head</header>",
                "<!doctype html><script x></script><header>not a head</header>",
            ),
        ] {
            assert_eq!(with_bridge(page, tag), want, "{page}");
        }
    }
}
