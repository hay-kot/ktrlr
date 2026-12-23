//! The iPhone push relay over real sockets, with a fake Apple over HTTP/2.

mod push_support;

use std::path::Path;
use std::time::{Duration, Instant};

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use axum::http::{Method, StatusCode, Version};
use ktrlr_cloud_server::Server;
use ktrlr_cloud_server::push::{Apns, SEAL_KEY_FILE};
use push_support::*;
use serde_json::{Value, json};
use test_support::eventually;

struct Relay {
    server: Server,
    hub: Hub,
    apple: FakeApple,
    clock: Clock,
    production: TestKey,
    sandbox: TestKey,
    dir: tempfile::TempDir,
}

async fn start(dir: &Path, apns: Apns) -> Server {
    Server::start_with_apns(dir, None, Default::default(), apns).await.unwrap()
}

async fn relay() -> Relay {
    relay_with(Some(both_environments()), |apns| apns).await
}

async fn relay_with(push: Option<Value>, apns: impl FnOnce(Apns) -> Apns) -> Relay {
    let dir = tempfile::tempdir().unwrap();
    let (production, sandbox) = (TestKey::new(), TestKey::new());
    std::fs::write(dir.path().join("PRODKEY123.p8"), &production.pem).unwrap();
    std::fs::write(dir.path().join("SANDKEY123.p8"), &sandbox.pem).unwrap();
    write_config(dir.path(), push);
    let apple = FakeApple::start().await;
    let clock = Clock::new();
    let server = start(dir.path(), apns(clock.apns(&apple))).await;
    let hub = Hub::new(&server);
    Relay { server, hub, apple, clock, production, sandbox, dir }
}

fn error(reply: &Reply) -> &str {
    reply.body["error"].as_str().unwrap_or_else(|| panic!("no error in {}", reply.body))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notification_reaches_apple_with_its_headers_and_payload() {
    let relay = relay().await;
    let registered = relay.hub.register(&TOKEN.to_uppercase(), "production").await;
    assert_eq!(registered.status, StatusCode::OK);
    assert_eq!(registered.headers["cache-control"], "no-store");
    let handle = registered.body["handle"].as_str().unwrap();
    assert!(!handle.contains(['=', '+', '/']), "{handle}");

    let sent = relay.hub.send(handle).await;
    assert_eq!((sent.status, sent.body), (StatusCode::OK, json!({ "sent": true })));

    let seen = relay.apple.seen();
    let [pushed] = &seen[..] else { panic!("{} notifications", seen.len()) };
    assert_eq!((&pushed.method, pushed.version), (&Method::POST, Version::HTTP_2));
    assert_eq!(pushed.path, format!("/3/device/{TOKEN}"));
    assert_eq!(pushed.header("apns-topic"), "app.ktrlr.ios");
    assert_eq!(pushed.header("apns-push-type"), "alert");
    assert_eq!(pushed.header("apns-priority"), "10");
    assert_eq!(pushed.header("apns-expiration"), (START_MS / 1000 + 3600).to_string());
    assert_eq!(pushed.header("apns-collapse-id"), "row-1");
    let payload: Value = serde_json::from_slice(&pushed.body).unwrap();
    assert_eq!(
        payload,
        json!({
            "aps": {
                "alert": { "title": "Ktrlr", "body": "An agent needs you" },
                "mutable-content": 1,
                "sound": "default",
                "category": "needs-you",
                "interruption-level": "time-sensitive",
                "badge": 3,
            },
            "note": NOTE,
        })
    );
    let (header, claims) = relay.production.verify(&pushed.jwt());
    assert_eq!(header, json!({ "alg": "ES256", "kid": "PRODKEY123" }));
    assert_eq!(claims, json!({ "iss": "TEAMID1234", "iat": START_MS / 1000 }));

    let no_badge = json!({ "handle": handle, "note": NOTE, "collapse_id": "row-2" }).to_string();
    assert_eq!(relay.hub.post_raw("/push/send", no_badge).await.status, StatusCode::OK);
    let payload: Value = serde_json::from_slice(&relay.apple.seen()[1].body).unwrap();
    assert_eq!(payload["aps"].get("badge"), None);

    let handle = relay.hub.handle(TOKEN, "sandbox").await;
    assert_eq!(relay.hub.send(&handle).await.status, StatusCode::OK);
    let (header, _) = relay.sandbox.verify(&relay.apple.seen()[2].jwt());
    assert_eq!(header["kid"], "SANDKEY123");
    relay.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_token_is_reused_for_50_minutes_and_renewed_once_when_apple_calls_it_expired() {
    let relay = relay().await;
    let handle = relay.hub.handle(TOKEN, "production").await;
    let send = async || {
        assert_eq!(relay.hub.send(&handle).await.status, StatusCode::OK);
        relay.apple.seen().last().unwrap().jwt()
    };
    let first = send().await;
    relay.clock.advance(50 * 60 * 1000 - 1);
    assert_eq!(send().await, first);
    relay.clock.advance(1);
    let second = send().await;
    assert_ne!(second, first);
    assert_eq!(relay.production.verify(&second).1["iat"], START_MS / 1000 + 50 * 60);

    relay.clock.advance(1000);
    relay.apple.answer_next(&[(403, "ExpiredProviderToken")]);
    let third = send().await;
    assert_ne!(third, second);
    let seen = relay.apple.seen();
    assert_eq!(seen[seen.len() - 2].jwt(), second, "the refused try");

    let before = relay.apple.seen().len();
    relay.apple.answer_next(&[(403, "ExpiredProviderToken"), (403, "ExpiredProviderToken")]);
    assert_eq!(relay.hub.send(&handle).await.status, StatusCode::BAD_GATEWAY);
    assert_eq!(relay.apple.seen().len(), before + 2, "one more try, not a loop");

    // A replaced key file signs at once.
    let replaced = TestKey::new();
    std::fs::write(relay.dir.path().join("PRODKEY123.p8"), &replaced.pem).unwrap();
    replaced.verify(&send().await);
    relay.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_apple_says_comes_back_as_gone_or_as_a_bad_gateway() {
    let relay = relay().await;
    let handle = relay.hub.handle(TOKEN, "production").await;
    for (status, reason, answers) in [
        (410, "Unregistered", StatusCode::GONE),
        (410, "", StatusCode::GONE),
        (400, "BadDeviceToken", StatusCode::GONE),
        (400, "DeviceTokenNotForTopic", StatusCode::BAD_GATEWAY),
        (403, "InvalidProviderToken", StatusCode::BAD_GATEWAY),
        (429, "TooManyRequests", StatusCode::BAD_GATEWAY),
        (500, "InternalServerError", StatusCode::BAD_GATEWAY),
    ] {
        relay.apple.answer_next(&[(status, reason)]);
        let reply = relay.hub.send(&handle).await;
        assert_eq!(reply.status, answers, "{status} {reason}");
        assert!(!error(&reply).is_empty());
    }
    relay.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_apple_that_hangs_or_is_not_there_is_a_bad_gateway() {
    assert_eq!(Apns::default().deadline, Duration::from_secs(10));
    // timing: the deadline is what is under test
    let deadline = Duration::from_secs(1);
    let relay = relay_with(Some(both_environments()), |apns| Apns { deadline, ..apns }).await;
    let handle = relay.hub.handle(TOKEN, "production").await;
    relay.apple.hang();
    let started = Instant::now();
    assert_eq!(relay.hub.send(&handle).await.status, StatusCode::BAD_GATEWAY);
    assert!(started.elapsed() >= deadline, "{:?}", started.elapsed());
    relay.server.stop().await;

    // A port that was free a moment ago: nothing listens on it.
    let nobody = format!("http://{}", std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap());
    let server = start(relay.dir.path(), Apns { production: nobody, ..Apns::default() }).await;
    assert_eq!(Hub::new(&server).send(&handle).await.status, StatusCode::BAD_GATEWAY);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handle_that_this_server_did_not_seal_is_refused() {
    let relay = relay().await;
    let handle = relay.hub.handle(TOKEN, "production").await;
    assert_ne!(relay.hub.handle(TOKEN, "production").await, handle, "a new nonce for each handle");

    let mut tampered = handle.clone().into_bytes();
    let middle = tampered.len() / 2;
    tampered[middle] = if tampered[middle] == b'A' { b'B' } else { b'A' };
    let other_version = format!("B{}", &handle[1..]);
    for bad in [String::from_utf8(tampered).unwrap(), other_version, handle[..handle.len() - 4].to_owned(), "not a handle".into(), String::new()] {
        let reply = relay.hub.send(&bad).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        assert!(error(&reply).contains("handle"));
    }
    relay.server.stop().await;

    // push.key lost: the server makes another, and the old handle no longer opens.
    std::fs::remove_file(relay.dir.path().join(SEAL_KEY_FILE)).unwrap();
    let server = start(relay.dir.path(), relay.clock.apns(&relay.apple)).await;
    let hub = Hub::new(&server);
    assert_eq!(hub.send(&handle).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(relay.dir.path().join(SEAL_KEY_FILE)).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(relay.apple.seen().is_empty());
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_fields_and_bodies_over_4_kb_are_refused() {
    let relay = relay().await;
    let handle = relay.hub.handle(TOKEN, "production").await;
    for token in ["", "a1", "zz".repeat(32).as_str(), "a".repeat(65).as_str(), "ab".repeat(101).as_str()] {
        let reply = relay.hub.register(token, "production").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{token}");
    }
    assert_eq!(relay.hub.register(TOKEN, "staging").await.status, StatusCode::BAD_REQUEST);

    let send = |note: &str, collapse_id: &str| json!({ "handle": handle, "note": note, "collapse_id": collapse_id }).to_string();
    for (body, says) in [
        (send("not base64!", "c"), "note"),
        (send("", "c"), "note"),
        // Under the body limit, over what Apple takes once the alert is around it.
        (send(&"A".repeat(3940), "c"), "too long"),
        (send(NOTE, ""), "collapse_id"),
        (send(NOTE, &"c".repeat(65)), "collapse_id"),
        (send(NOTE, "a\nb"), "collapse_id"),
        (json!({ "handle": handle }).to_string(), "JSON"),
        ("{".into(), "JSON"),
    ] {
        let reply = relay.hub.post_raw("/push/send", body.clone()).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{says}: {}", reply.body);
        assert!(error(&reply).contains(says), "{says}: {}", reply.body);
    }
    assert_eq!(relay.hub.post_raw("/push/send", send(NOTE, &"c".repeat(64))).await.status, StatusCode::OK);

    for path in ["/push/register", "/push/send"] {
        let reply = relay.hub.post_raw(path, json!({ "token": "a".repeat(5000) }).to_string()).await;
        assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE, "{path}");
        assert!(error(&reply).contains("4 KB"));
    }
    assert_eq!(relay.apple.seen().len(), 1);
    relay.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_client_and_each_phone_has_a_limit() {
    let mut relay = relay().await;
    let limited = |reply: &Reply| {
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(reply.headers["retry-after"].to_str().unwrap().parse::<u64>().unwrap() >= 1);
    };

    for _ in 0..30 {
        relay.hub.handle(TOKEN, "production").await;
    }
    limited(&relay.hub.register(TOKEN, "production").await);
    relay.hub.address = "203.0.113.2".into();
    let handle = relay.hub.handle(TOKEN, "production").await;
    let second = relay.hub.handle(TOKEN, "sandbox").await;

    // One phone, from more than one hub and through more than one handle.
    for n in 0..120 {
        relay.hub.address = format!("198.51.100.{}", n % 3);
        assert_eq!(relay.hub.send(if n % 2 == 0 { &handle } else { &second }).await.status, StatusCode::OK, "{n}");
    }
    limited(&relay.hub.send(&handle).await);
    limited(&relay.hub.send(&second).await);
    let other = relay.hub.handle(&"cd".repeat(32), "production").await;
    assert_eq!(relay.hub.send(&other).await.status, StatusCode::OK);

    // One hub, whatever it sends: a refused request counts too.
    relay.hub.address = "192.0.2.9".into();
    for _ in 0..600 {
        assert_eq!(relay.hub.send("nothing").await.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    limited(&relay.hub.send(&other).await);
    relay.clock.advance(60 * 60 * 1000);
    assert_eq!(relay.hub.send(&other).await.status, StatusCode::OK);
    relay.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_environment_works_alone() {
    for (configured, missing) in [("production", "sandbox"), ("sandbox", "production")] {
        let both = relay().await;
        let stale = both.hub.handle(TOKEN, missing).await;
        let mut push = both_environments();
        push.as_object_mut().unwrap().remove(missing);
        write_config(both.dir.path(), Some(push));
        eventually("the edit to apply", async || both.server.config().push.as_ref().is_some_and(|p| p.sandbox.is_none() || p.production.is_none())).await;

        let handle = both.hub.handle(TOKEN, configured).await;
        assert_eq!(both.hub.send(&handle).await.status, StatusCode::OK);
        assert_eq!(both.hub.register(TOKEN, missing).await.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(both.hub.send(&stale).await.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(both.apple.seen().len(), 1);
        both.server.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn push_turns_on_without_a_restart() {
    let relay = relay_with(None, |apns| apns).await;
    let off = async || {
        for reply in [relay.hub.register(TOKEN, "production").await, relay.hub.send("handle").await] {
            assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
            assert!(error(&reply).contains("push"));
        }
    };
    off().await;

    let mut push = both_environments();
    push["production"]["key_file"] = "later.p8".into();
    write_config(relay.dir.path(), Some(push));
    eventually("push to apply", async || relay.server.config().push.is_some()).await;
    assert_eq!(relay.hub.register(TOKEN, "production").await.status, StatusCode::SERVICE_UNAVAILABLE);
    std::fs::write(relay.dir.path().join("later.p8"), "not a key").unwrap();
    assert_eq!(relay.hub.register(TOKEN, "production").await.status, StatusCode::SERVICE_UNAVAILABLE);

    // The file alone, with no edit to cloud.json.
    std::fs::write(relay.dir.path().join("later.p8"), &relay.production.pem).unwrap();
    let handle = relay.hub.handle(TOKEN, "production").await;
    assert_eq!(relay.hub.send(&handle).await.status, StatusCode::OK);

    write_config(relay.dir.path(), None);
    eventually("push to go", async || relay.server.config().push.is_none()).await;
    assert_eq!(relay.hub.send(&handle).await.status, StatusCode::SERVICE_UNAVAILABLE);
    relay.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_starts_with_a_key_file_that_is_missing() {
    let mut push = both_environments();
    push["production"]["key_file"] = "nowhere.p8".into();
    let relay = relay_with(Some(push), |apns| apns).await;
    assert_eq!(relay.hub.register(TOKEN, "production").await.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(relay.hub.register(TOKEN, "sandbox").await.status, StatusCode::OK);
    relay.server.stop().await;
}

/// Apple's `.p8` also names the curve inside the key, which the keys made here do not.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_in_the_shape_of_apples_p8_signs() {
    let relay = relay().await;
    let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &aws_lc_rs::rand::SystemRandom::new()).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, document.as_ref()).unwrap();
    let private = {
        use aws_lc_rs::encoding::AsBigEndian;
        pair.private_key().as_be_bytes().unwrap().as_ref().to_vec()
    };
    let p256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
    let der = [
        &[0x30, 0x81, 0x93, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01][..],
        p256,
        &[0x04, 0x79, 0x30, 0x77, 0x02, 0x01, 0x01, 0x04, 0x20],
        &private,
        &[0xa0, 0x0a],
        p256,
        &[0xa1, 0x44, 0x03, 0x42, 0x00],
        pair.public_key().as_ref(),
    ]
    .concat();
    std::fs::write(relay.dir.path().join("PRODKEY123.p8"), pem(&der)).unwrap();
    let handle = relay.hub.handle(TOKEN, "production").await;
    assert_eq!(relay.hub.send(&handle).await.status, StatusCode::OK);
    relay.server.stop().await;
}
