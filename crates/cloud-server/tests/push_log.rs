//! What the push relay writes to its log with every level on. Its own test binary: the subscriber is the
//! process's, so it also takes what libraries write through the `log` crate and from other threads.

mod push_support;

use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use ktrlr_cloud_server::Server;
use ktrlr_cloud_server::push::{Apns, SEAL_KEY_FILE};
use push_support::*;
use serde_json::json;
use test_support::eventually;

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trace_log_holds_no_token_handle_note_jwt_or_key() {
    let log = Log::default();
    let writer = log.clone();
    tracing_subscriber::fmt().with_env_filter("trace").with_ansi(false).with_writer(move || writer.clone()).init();

    let dir = tempfile::tempdir().unwrap();
    let key = TestKey::new();
    std::fs::write(dir.path().join("PRODKEY123.p8"), &key.pem).unwrap();
    std::fs::write(dir.path().join("broken.p8"), "SECRET-LOOKING-CONTENT").unwrap();
    let mut push = both_environments();
    push["sandbox"]["key_file"] = "broken.p8".into();
    write_config(dir.path(), Some(push.clone()));
    let apple = FakeApple::start().await;
    let server = Server::start_with_apns(dir.path(), None, Default::default(), Clock::new().apns(&apple)).await.unwrap();
    let hub = Hub::new(&server);

    let handle = hub.handle(TOKEN, "production").await;
    assert_eq!(hub.register(TOKEN, "sandbox").await.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(hub.send(&handle).await.status, StatusCode::OK);
    apple.answer_next(&[(403, "ExpiredProviderToken"), (200, ""), (410, "Unregistered"), (400, "BadTopic")]);
    for status in [StatusCode::OK, StatusCode::GONE, StatusCode::BAD_GATEWAY] {
        assert_eq!(hub.send(&handle).await.status, status);
    }
    // Requests whose own text a parser's error could quote back.
    hub.post_raw("/push/send", json!({ "handle": handle, "note": NOTE, "collapse_id": "c", "badge": NOTE }).to_string()).await;
    hub.post_raw("/push/register", json!({ "token": TOKEN, "environment": TOKEN }).to_string()).await;
    hub.send(&format!("{handle}x")).await;

    // A key file that goes missing under a running server, after an edit.
    push["production"]["key_file"] = "gone.p8".into();
    write_config(dir.path(), Some(push));
    eventually("the warning about gone.p8", async || String::from_utf8_lossy(&log.0.lock().unwrap()).contains("gone.p8")).await;
    server.stop().await;

    let nobody = format!("http://{}", std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap());
    write_config(dir.path(), Some(both_environments()));
    std::fs::write(dir.path().join("SANDKEY123.p8"), &key.pem).unwrap();
    let server = Server::start_with_apns(dir.path(), None, Default::default(), Apns { production: nobody, ..Apns::default() }).await.unwrap();
    assert_eq!(Hub::new(&server).send(&handle).await.status, StatusCode::BAD_GATEWAY);
    server.stop().await;

    let written = String::from_utf8_lossy(&log.0.lock().unwrap()).into_owned();
    for expected in ["path=/push/send", "Apple refused a notification", "cannot reach Apple", "broken.p8", "gone.p8"] {
        assert!(written.contains(expected), "the log never says {expected:?}, so it may not be capturing");
    }
    let jwts: Vec<String> = apple.seen().iter().map(|p| p.jwt()).collect();
    let seal_key = std::fs::read_to_string(dir.path().join(SEAL_KEY_FILE)).unwrap();
    let mut secrets = vec![TOKEN.to_owned(), TOKEN.to_uppercase(), handle, NOTE.to_owned(), "SECRET-LOOKING".to_owned(), seal_key.trim().to_owned()];
    secrets.extend(key.pem.lines().filter(|line| !line.starts_with('-')).map(str::to_owned));
    secrets.extend(jwts.iter().flat_map(|jwt| jwt.split('.').skip(1).map(str::to_owned)));
    for secret in secrets {
        let found = written.lines().find(|line| line.contains(&secret));
        assert!(found.is_none(), "the log holds a secret: {found:?}");
    }
}
