//! A fake Apple on 127.0.0.1, a server pointed at it and the calls a hub makes.

// Two test binaries share this, and neither uses all of it.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair, UnparsedPublicKey};
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, Response, StatusCode, Version};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hyper::body::Incoming;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo};
use ktrlr_cloud_server::Server;
use ktrlr_cloud_server::push::Apns;
use serde_json::{Value, json};

pub const TOKEN: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
pub const NOTE: &str = "c2VhbGVkLW5vdGUtdGhhdC1vbmx5LXRoZS1waG9uZS1vcGVucw==";
pub const START_MS: i64 = 1_800_000_000_000;

/// A signing key made for this run.
pub struct TestKey {
    pub pem: String,
    public: Vec<u8>,
}

impl TestKey {
    pub fn new() -> TestKey {
        let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, document.as_ref()).unwrap();
        TestKey { pem: pem(document.as_ref()), public: pair.public_key().as_ref().to_vec() }
    }

    /// The header and claims of `jwt`, once its signature checks out.
    pub fn verify(&self, jwt: &str) -> (Value, Value) {
        let (signed, signature) = jwt.rsplit_once('.').unwrap();
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &self.public).verify(signed.as_bytes(), &URL_SAFE_NO_PAD.decode(signature).unwrap()).expect("the key signed the token");
        let (header, claims) = signed.split_once('.').unwrap();
        let read = |part: &str| serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap();
        (read(header), read(claims))
    }
}

pub fn pem(der: &[u8]) -> String {
    let body = STANDARD.encode(der);
    let lines: Vec<&str> = body.as_bytes().chunks(64).map(|line| std::str::from_utf8(line).unwrap()).collect();
    format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", lines.join("\n"))
}

#[derive(Clone)]
pub struct Pushed {
    pub method: Method,
    pub path: String,
    pub version: Version,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Pushed {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).unwrap_or_else(|| panic!("no {name}")).to_str().unwrap()
    }

    pub fn jwt(&self) -> String {
        self.header("authorization").strip_prefix("bearer ").unwrap().to_owned()
    }
}

#[derive(Default)]
struct Script {
    seen: Vec<Pushed>,
    answers: VecDeque<(u16, &'static str)>,
    hang: bool,
}

#[derive(Clone)]
pub struct FakeApple {
    pub url: String,
    script: Arc<Mutex<Script>>,
}

impl FakeApple {
    pub async fn start() -> FakeApple {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let apple = FakeApple { url: format!("http://{}", listener.local_addr().unwrap()), script: Arc::default() };
        let script = apple.script.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let script = script.clone();
                let service = hyper::service::service_fn(move |request| answer(script.clone(), request));
                tokio::spawn(async move { hyper::server::conn::http2::Builder::new(TokioExecutor::new()).serve_connection(TokioIo::new(stream), service).await });
            }
        });
        apple
    }

    /// Answers the next notifications this way, in order; after them, 200.
    pub fn answer_next(&self, answers: &[(u16, &'static str)]) {
        self.script.lock().unwrap().answers.extend(answers);
    }

    pub fn hang(&self) {
        self.script.lock().unwrap().hang = true;
    }

    pub fn seen(&self) -> Vec<Pushed> {
        self.script.lock().unwrap().seen.clone()
    }
}

async fn answer(script: Arc<Mutex<Script>>, request: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(Body::new(body), 1 << 20).await.unwrap().to_vec();
    let next = {
        let mut script = script.lock().unwrap();
        script.seen.push(Pushed { method: parts.method, path: parts.uri.path().to_owned(), version: parts.version, headers: parts.headers, body });
        (!script.hang).then(|| script.answers.pop_front().unwrap_or((200, "")))
    };
    let Some((status, reason)) = next else { return std::future::pending().await };
    let body = if reason.is_empty() { Body::empty() } else { Body::from(json!({ "reason": reason }).to_string()) };
    Ok(Response::builder().status(status).body(body).unwrap())
}

#[derive(Clone)]
pub struct Clock(Arc<AtomicI64>);

impl Clock {
    pub fn new() -> Clock {
        Clock(Arc::new(AtomicI64::new(START_MS)))
    }

    pub fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }

    pub fn apns(&self, apple: &FakeApple) -> Apns {
        let now = self.0.clone();
        Apns { production: apple.url.clone(), sandbox: apple.url.clone(), clock: Arc::new(move || now.load(Ordering::SeqCst)), ..Apns::default() }
    }
}

pub fn write_config(dir: &Path, push: Option<Value>) {
    // Both environments sit behind one trusted proxy, so a test can be any client address.
    let mut config = json!({ "listen": "127.0.0.1:0", "trusted_proxies": ["127.0.0.0/8"] });
    if let Some(push) = push {
        config["push"] = push;
    }
    // Write then rename, as editors do, so the watcher never reads half a file.
    let tmp = dir.join("cloud.json.tmp");
    std::fs::write(&tmp, config.to_string()).unwrap();
    std::fs::rename(tmp, dir.join("cloud.json")).unwrap();
}

pub fn environment(key_id: &str) -> Value {
    json!({ "key_id": key_id, "key_file": format!("{key_id}.p8") })
}

pub fn both_environments() -> Value {
    json!({ "topic": "app.ktrlr.ios", "team_id": "TEAMID1234", "production": environment("PRODKEY123"), "sandbox": environment("SANDKEY123") })
}

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

pub struct Hub {
    pub addr: SocketAddr,
    client: Client<HttpConnector, Body>,
    pub address: String,
}

impl Hub {
    pub fn new(server: &Server) -> Hub {
        Hub { addr: server.local_addr(), client: Client::builder(TokioExecutor::new()).build_http(), address: "203.0.113.1".into() }
    }

    pub async fn post_raw(&self, path: &str, body: String) -> Reply {
        let request = Request::post(format!("http://{}{path}", self.addr)).header("content-type", "application/json").header("x-forwarded-for", &self.address).body(Body::from(body)).unwrap();
        let response = self.client.request(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let body = axum::body::to_bytes(Body::new(body), 1 << 20).await.unwrap();
        Reply { status: parts.status, headers: parts.headers, body: serde_json::from_slice(&body).unwrap_or(Value::Null) }
    }

    pub async fn register(&self, token: &str, environment: &str) -> Reply {
        self.post_raw("/push/register", json!({ "token": token, "environment": environment }).to_string()).await
    }

    pub async fn handle(&self, token: &str, environment: &str) -> String {
        let reply = self.register(token, environment).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        reply.body["handle"].as_str().unwrap().to_owned()
    }

    pub async fn send(&self, handle: &str) -> Reply {
        self.post_raw("/push/send", json!({ "handle": handle, "note": NOTE, "collapse_id": "row-1", "badge": 3 }).to_string()).await
    }
}
