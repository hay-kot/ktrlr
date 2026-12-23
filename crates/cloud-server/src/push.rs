//! The iPhone push relay: `/push/register` seals a device token into a handle, and `/push/send` opens the handle and
//! hands the daemon's sealed note to Apple. It stores nothing and needs no account.
//!
//! Nothing here logs a device token, a handle, a note, a JWT or key material, at any level. That is why no type
//! that holds one derives `Debug`, and why a parser's error text, which can quote its input, never leaves this file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, StatusCode, Version, header};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use ktrlr_cloud_proto::PushEnvironment;
use rustls_pki_types::PrivatePkcs8KeyDer;
use rustls_pki_types::pem::PemObject;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::auth::{Clock, system_clock};
use crate::config::{Config, Push, PushKey};

/// The key handles are sealed with, in the data folder beside `cloud.db`.
pub const SEAL_KEY_FILE: &str = "push.key";
/// Apple refuses a longer payload.
const MAX_PAYLOAD_BYTES: usize = 4096;
const MAX_COLLAPSE_ID_BYTES: usize = 64;
/// Apple does not fix the length of a device token. Today's are 32 bytes, and the Simulator's are longer.
const TOKEN_BYTES: std::ops::RangeInclusive<usize> = 32..=100;
const HANDLE_VERSION: u8 = 1;
const NONCE_BYTES: usize = 12;
/// Apple refuses a provider token older than 60 minutes, and one renewed more often than every 20.
const JWT_REUSE_MS: i64 = 50 * 60 * 1000;
const EXPIRES_AFTER_SECS: i64 = 60 * 60;
const MAX_ANSWER_BYTES: usize = 4 * 1024;

/// Where Apple is, how long it gets to answer, and the time. Only code sets these: no `cloud.json` key may send
/// device tokens anywhere but to Apple.
#[derive(Clone)]
pub struct Apns {
    pub production: String,
    pub sandbox: String,
    pub deadline: Duration,
    pub clock: Clock,
}

impl Default for Apns {
    fn default() -> Self {
        Apns { production: "https://api.push.apple.com".into(), sandbox: "https://api.sandbox.push.apple.com".into(), deadline: Duration::from_secs(10), clock: system_clock() }
    }
}

/// What a handle seals.
pub struct Device {
    pub token: Vec<u8>,
    pub topic: String,
    pub environment: PushEnvironment,
}

impl Device {
    /// The same for every handle of one token, so a second handle for a phone shares its limit.
    pub fn limit_key(&self) -> String {
        crate::documents::sha256_hex(&self.token)
    }
}

/// A hex device token as bytes, or None when it is not one.
pub fn parse_token(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !TOKEN_BYTES.contains(&(text.len() / 2)) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok()).collect()
}

/// One notification, checked and ready for Apple.
pub struct Notification {
    payload: Vec<u8>,
    collapse_id: HeaderValue,
}

impl Notification {
    /// Err names the field that cannot go out.
    pub fn new(note: &str, collapse_id: &str, badge: Option<u32>) -> Result<Self, &'static str> {
        if STANDARD.decode(note).map_or(true, |sealed| sealed.is_empty()) {
            return Err("note is not base64");
        }
        if collapse_id.is_empty() || collapse_id.len() > MAX_COLLAPSE_ID_BYTES {
            return Err("collapse_id is 1 to 64 bytes");
        }
        let collapse_id = HeaderValue::from_str(collapse_id).map_err(|_| "collapse_id is printable ASCII")?;
        let mut payload = json!({
            "aps": {
                "alert": { "title": "Ktrlr", "body": "An agent needs you" },
                "mutable-content": 1,
                "sound": "default",
                "category": "needs-you",
                "interruption-level": "time-sensitive",
            },
            "note": note,
        });
        if let Some(badge) = badge {
            payload["aps"]["badge"] = badge.into();
        }
        let payload = payload.to_string().into_bytes();
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err("note is too long");
        }
        Ok(Notification { payload, collapse_id })
    }
}

/// Why push cannot serve an environment now. The log says more; a caller learns only that it cannot.
#[derive(Debug, PartialEq, Eq)]
pub struct Unavailable;

#[derive(Debug, PartialEq, Eq)]
pub enum SendError {
    /// Apple says the token is gone.
    Gone,
    /// Apple refused or cannot be reached.
    Failed,
}

/// The key that signs provider tokens for one environment, as read from its file just now.
pub struct Signer {
    team_id: String,
    key_id: String,
    digest: [u8; 32],
    pair: EcdsaKeyPair,
}

impl Signer {
    fn read(data: &Path, team_id: &str, key: &PushKey) -> Result<Self, String> {
        let path = data.join(&key.key_file);
        let pem = std::fs::read(&path).map_err(|e| format!("cannot read key_file {}: {e}", path.display()))?;
        let pair = PrivatePkcs8KeyDer::from_pem_slice(&pem)
            .ok()
            .and_then(|der| EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der.secret_pkcs8_der()).ok())
            .ok_or_else(|| format!("key_file {} is not a P-256 private key in PEM, as Apple's .p8 file is", path.display()))?;
        Ok(Signer { team_id: team_id.to_owned(), key_id: key.key_id.clone(), digest: Sha256::digest(&pem).into(), pair })
    }

    fn jwt(&self, now_ms: i64) -> Option<String> {
        let part = |value: serde_json::Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let signed = format!("{}.{}", part(json!({ "alg": "ES256", "kid": self.key_id })), part(json!({ "iss": self.team_id, "iat": now_ms / 1000 })));
        let signature = self.pair.sign(&SystemRandom::new(), signed.as_bytes()).ok()?;
        Some(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature.as_ref())))
    }
}

struct Jwt {
    digest: [u8; 32],
    made_at: i64,
    text: String,
}

enum Answer {
    Sent,
    Gone,
    ExpiredToken,
    Refused,
}

#[derive(Clone)]
pub struct Relay(Arc<Inner>);

struct Inner {
    data: PathBuf,
    seal: LessSafeKey,
    apns: Apns,
    client: Client<HttpsConnector<HttpConnector>, Body>,
    /// By team and key id: Apple counts how often one key makes a new token, whichever environment it serves.
    jwts: Mutex<HashMap<(String, String), Jwt>>,
    /// The last problem logged per environment, so a missing key file is said once and not on every request.
    warned: Mutex<HashMap<&'static str, String>>,
}

impl Relay {
    pub fn new(data: &Path, apns: Apns) -> anyhow::Result<Relay> {
        let key = crate::usercontent::load_or_create_key(data, SEAL_KEY_FILE)?;
        let seal = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &key).map_err(|_| anyhow::anyhow!("cannot use {SEAL_KEY_FILE}"))?);
        let https = HttpsConnectorBuilder::new().with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())?.https_or_http().enable_http2().build();
        // The pings find a pooled connection that died, which would otherwise cost every send its whole deadline.
        let client = Client::builder(TokioExecutor::new())
            .http2_only(true)
            .timer(TokioTimer::new())
            .pool_timer(TokioTimer::new())
            .http2_keep_alive_interval(Duration::from_secs(30))
            .http2_keep_alive_timeout(Duration::from_secs(5))
            .build(https);
        Ok(Relay(Arc::new(Inner { data: data.to_path_buf(), seal, apns, client, jwts: Mutex::default(), warned: Mutex::default() })))
    }

    pub fn now(&self) -> i64 {
        (self.0.apns.clock)()
    }

    pub fn seal(&self, device: &Device) -> anyhow::Result<String> {
        let mut nonce = [0u8; NONCE_BYTES];
        getrandom::fill(&mut nonce).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
        let environment = match device.environment {
            PushEnvironment::Sandbox => 0,
            PushEnvironment::Production => 1,
        };
        let topic_len = u8::try_from(device.topic.len())?;
        let mut sealed = [&[environment, topic_len], device.topic.as_bytes(), &device.token].concat();
        self.0.seal.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from([HANDLE_VERSION]), &mut sealed).map_err(|_| anyhow::anyhow!("cannot seal a handle"))?;
        Ok(URL_SAFE_NO_PAD.encode([&[HANDLE_VERSION], nonce.as_slice(), &sealed].concat()))
    }

    /// None for anything this server's key did not seal.
    pub fn open(&self, handle: &str) -> Option<Device> {
        let bytes = URL_SAFE_NO_PAD.decode(handle).ok()?;
        let (&version, rest) = bytes.split_first()?;
        if version != HANDLE_VERSION || rest.len() < NONCE_BYTES {
            return None;
        }
        let (nonce, sealed) = rest.split_at(NONCE_BYTES);
        let mut sealed = sealed.to_vec();
        let plain = self.0.seal.open_in_place(Nonce::try_assume_unique_for_key(nonce).ok()?, Aad::from([version]), &mut sealed).ok()?;
        let [environment, topic_len, rest @ ..] = plain else { return None };
        let environment = match environment {
            0 => PushEnvironment::Sandbox,
            1 => PushEnvironment::Production,
            _ => return None,
        };
        let (topic, token) = rest.split_at_checked(usize::from(*topic_len))?;
        Some(Device { token: token.to_vec(), topic: String::from_utf8(topic.to_vec()).ok()?, environment })
    }

    /// The signing key for `environment`. The file is read on each use, so one that is added or replaced applies
    /// without an edit to `cloud.json`.
    pub fn signer(&self, push: &Push, environment: PushEnvironment) -> Result<Signer, Unavailable> {
        let (name, key) = match environment {
            PushEnvironment::Sandbox => ("sandbox", &push.sandbox),
            PushEnvironment::Production => ("production", &push.production),
        };
        let Some(key) = key else { return Err(Unavailable) };
        let read = Signer::read(&self.0.data, &push.team_id, key);
        let mut warned = self.0.warned.lock().unwrap_or_else(PoisonError::into_inner);
        match read {
            Ok(signer) => {
                warned.remove(name);
                Ok(signer)
            }
            Err(problem) => {
                if warned.get(name) != Some(&problem) {
                    tracing::warn!("push.{name} is off: {problem}");
                    warned.insert(name, problem);
                }
                Err(Unavailable)
            }
        }
    }

    /// Says in the log which configured key files cannot be used, before a phone finds out.
    pub fn check(&self, config: &Config) {
        let Some(push) = &config.push else { return };
        for environment in [PushEnvironment::Production, PushEnvironment::Sandbox] {
            let _ = self.signer(push, environment);
        }
    }

    pub async fn send(&self, signer: &Signer, device: &Device, notification: &Notification) -> Result<(), SendError> {
        let answered = tokio::time::timeout(self.0.apns.deadline, async {
            let jwt = self.jwt(signer, None).ok_or(SendError::Failed)?;
            match self.post(&jwt, device, notification).await? {
                Answer::ExpiredToken => {
                    let jwt = self.jwt(signer, Some(&jwt)).ok_or(SendError::Failed)?;
                    self.post(&jwt, device, notification).await
                }
                answer => Ok(answer),
            }
        })
        .await;
        match answered {
            Ok(answer) => match answer? {
                Answer::Sent => Ok(()),
                Answer::Gone => Err(SendError::Gone),
                Answer::ExpiredToken | Answer::Refused => Err(SendError::Failed),
            },
            Err(_) => {
                tracing::warn!("Apple did not answer in time");
                Err(SendError::Failed)
            }
        }
    }

    /// The provider token in use, or a new one when it is old, its key changed, or Apple called `expired` too old.
    /// Sends that were refused together share the one new token.
    fn jwt(&self, signer: &Signer, expired: Option<&str>) -> Option<String> {
        let now = self.now();
        let mut jwts = self.0.jwts.lock().unwrap_or_else(PoisonError::into_inner);
        let id = (signer.team_id.clone(), signer.key_id.clone());
        if let Some(jwt) = jwts.get(&id)
            && jwt.digest == signer.digest
            && (0..JWT_REUSE_MS).contains(&(now - jwt.made_at))
            && expired != Some(jwt.text.as_str())
        {
            return Some(jwt.text.clone());
        }
        let text = signer.jwt(now)?;
        jwts.insert(id, Jwt { digest: signer.digest, made_at: now, text: text.clone() });
        Some(text)
    }

    async fn post(&self, jwt: &str, device: &Device, notification: &Notification) -> Result<Answer, SendError> {
        let base = match device.environment {
            PushEnvironment::Sandbox => &self.0.apns.sandbox,
            PushEnvironment::Production => &self.0.apns.production,
        };
        let mut authorization = HeaderValue::from_str(&format!("bearer {jwt}")).map_err(|_| SendError::Failed)?;
        authorization.set_sensitive(true);
        let request = Request::builder()
            .method(Method::POST)
            .version(Version::HTTP_2)
            .uri(format!("{base}/3/device/{}", crate::usercontent::encode_hex(&device.token)))
            .header(header::AUTHORIZATION, authorization)
            .header("apns-topic", &device.topic)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .header("apns-expiration", self.now() / 1000 + EXPIRES_AFTER_SECS)
            .header("apns-collapse-id", notification.collapse_id.clone())
            .body(Body::from(notification.payload.clone()))
            .map_err(|_| SendError::Failed)?;
        let response = self.0.client.request(request).await.map_err(|e| {
            let cause = std::error::Error::source(&e).map(ToString::to_string).unwrap_or_default();
            tracing::warn!(error = %e, %cause, "cannot reach Apple");
            SendError::Failed
        })?;
        let status = response.status();
        if status == StatusCode::OK {
            return Ok(Answer::Sent);
        }
        let body = axum::body::to_bytes(Body::new(response.into_body()), MAX_ANSWER_BYTES).await.unwrap_or_default();
        let reason = serde_json::from_slice::<serde_json::Value>(&body).ok().and_then(|v| v["reason"].as_str().map(str::to_owned));
        // Apple's reasons are single words. Anything else could echo what was sent.
        let reason = reason.filter(|r| r.len() <= 64 && r.bytes().all(|b| b.is_ascii_alphabetic())).unwrap_or_default();
        Ok(match (status, reason.as_str()) {
            (StatusCode::GONE, _) | (StatusCode::BAD_REQUEST, "BadDeviceToken") => Answer::Gone,
            (StatusCode::FORBIDDEN, "ExpiredProviderToken") => Answer::ExpiredToken,
            _ => {
                tracing::warn!(status = status.as_u16(), %reason, "Apple refused a notification");
                Answer::Refused
            }
        })
    }
}
