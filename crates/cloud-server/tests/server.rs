//! The server over real sockets: probes, the web app, the operator CLI and live config reload.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use ktrlr_cloud_proto::{Account, Health, Version};
use ktrlr_cloud_server::Server;
use ktrlr_cloud_server::config::{ERROR_FILE, FILE};
use test_support::eventually;

/// FSEvents can take seconds to deliver when the machine is busy.
const PATIENCE: Duration = Duration::from_secs(20);

fn write_config(dir: &Path, json: &str) {
    // Write then rename, as editors do, so the watcher never reads half a file.
    let tmp = dir.join("cloud.json.tmp");
    std::fs::write(&tmp, json).unwrap();
    std::fs::rename(tmp, dir.join(FILE)).unwrap();
}

fn get(addr: SocketAddr, path: &str) -> std::io::Result<(u16, String)> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(stream, "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw)?;
    let status = raw.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let body = raw.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default();
    Ok((status, body))
}

async fn get_async(addr: SocketAddr, path: &'static str) -> std::io::Result<(u16, String)> {
    tokio::task::spawn_blocking(move || get(addr, path)).await.unwrap()
}

async fn start(dir: &Path) -> Server {
    write_config(dir, r#"{"listen": "127.0.0.1:0"}"#);
    Server::start(dir, None).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn probes_api_and_web_app_answer() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path()).await;
    let addr = server.local_addr();

    let (status, body) = get_async(addr, "/healthz").await.unwrap();
    assert_eq!(status, 200);
    assert_eq!(serde_json::from_str::<Health>(&body).unwrap(), Health { ok: true });

    let (status, body) = get_async(addr, "/version").await.unwrap();
    assert_eq!(status, 200);
    let version: Version = serde_json::from_str(&body).unwrap();
    assert_eq!((version.name.as_str(), version.version.as_str()), ("ktrlr-cloud", env!("CARGO_PKG_VERSION")));
    assert!(version.schema >= 1);

    let (status, body) = get_async(addr, "/api/nothing-here").await.unwrap();
    assert_eq!(status, 404);
    assert!(body.contains("\"error\""), "{body}");

    // The web app answers its own paths and every deep link, so the client can route them.
    for path in ["/", "/d/some/deep/link"] {
        let (status, body) = get_async(addr, path).await.unwrap();
        assert_eq!(status, 200, "{path}");
        assert!(body.contains("ktrlr cloud"), "{path}: {body}");
    }
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn config_edits_apply_live_and_a_bad_edit_keeps_the_last_good_config() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path()).await;
    let first = server.local_addr();
    assert_eq!(server.config().public_url, None);

    // A good edit applies without a restart.
    write_config(dir.path(), r#"{"listen": "127.0.0.1:0", "public_url": "https://cloud.example.com", "direct": true}"#);
    eventually("public_url to apply", async || server.config().public_url.as_deref() == Some("https://cloud.example.com")).await;
    assert_eq!(server.local_addr(), first, "an edit that keeps listen keeps the socket");

    // A bad edit keeps the last good config, says why in cloud.error, and the server keeps serving.
    write_config(dir.path(), r#"{"listen": "127.0.0.1:0", "public_url": "https://cloud.example.com", "direct": true, "colour": "red"}"#);
    let error_file = dir.path().join(ERROR_FILE);
    eventually("cloud.error", async || error_file.is_file()).await;
    assert!(std::fs::read_to_string(&error_file).unwrap().contains("colour"));
    assert_eq!(server.config().public_url.as_deref(), Some("https://cloud.example.com"));
    assert_eq!(get_async(first, "/healthz").await.unwrap().0, 200);

    // Moving listen moves the server: the new address answers and the old one stops.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    write_config(dir.path(), &format!(r#"{{"listen": "{free}", "public_url": "https://cloud.example.com", "direct": true}}"#));
    let mut moved = server.addr_changes();
    tokio::time::timeout(PATIENCE, moved.wait_for(|a| *a == free)).await.expect("listen to move").unwrap();
    eventually("cloud.error to clear", async || !error_file.exists()).await;
    assert_eq!(get_async(free, "/healthz").await.unwrap().0, 200);
    eventually("the old address to stop answering", async || get_async(first, "/healthz").await.is_err()).await;

    // An address the server cannot take is a bad edit too: it stays where it is.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    write_config(dir.path(), &format!(r#"{{"listen": "{}"}}"#, taken.local_addr().unwrap()));
    eventually("cloud.error for a taken address", async || error_file.is_file()).await;
    assert!(std::fs::read_to_string(&error_file).unwrap().contains("cannot listen"));
    assert_eq!(server.local_addr(), free);
    assert_eq!(server.config().public_url.as_deref(), Some("https://cloud.example.com"));
    assert_eq!(get_async(free, "/healthz").await.unwrap().0, 200);

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_config_at_start_fails_the_start() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), r#"{"listen": "nowhere"}"#);
    let error = Server::start(dir.path(), None).await.err().expect("a bad config must not start");
    assert!(error.to_string().contains("listen"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_https_config_with_no_proxy_list_fails_the_start_unless_it_runs_direct() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), r#"{"listen": "127.0.0.1:0", "public_url": "https://cloud.example.com"}"#);
    let error = Server::start(dir.path(), None).await.err().expect("an https server with no proxy list must not start");
    assert!(error.to_string().contains("trusted_proxies") && error.to_string().contains("direct"), "{error}");
    write_config(dir.path(), r#"{"listen": "127.0.0.1:0", "public_url": "https://cloud.example.com", "direct": true}"#);
    Server::start(dir.path(), None).await.unwrap().stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_list_prints_every_account() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path()).await;
    let ada = server.store().create_account("ada@example.com").unwrap();
    let bob = server.store().create_account("bob@example.com").unwrap();

    let cli = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_ktrlr-cloud")).arg("--data").arg(dir.path()).args(args).output().unwrap();
    let out = cli(&["accounts", "list", "--json"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(serde_json::from_slice::<Vec<Account>>(&out.stdout).unwrap(), vec![ada.clone(), bob]);

    let out = cli(&["accounts", "list"]);
    let table = String::from_utf8(out.stdout).unwrap();
    assert!(table.starts_with("ID") && table.contains(&ada.id) && table.contains("bob@example.com"), "{table}");
    server.stop().await;

    let empty = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ktrlr-cloud")).arg("--data").arg(empty.path()).args(["accounts", "list"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no cloud.db"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_operator_adds_accounts_and_makes_tokens_without_mail() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), r#"{"listen": "127.0.0.1:0", "policies": [{"name": "team", "matches": ["*@example.com"]}]}"#);
    let server = Server::start(dir.path(), None).await.unwrap();
    let cli = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_ktrlr-cloud")).arg("--data").arg(dir.path()).args(args).output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();

    let missing = cli(&["accounts", "token", "create", "--email", "ada@example.com", "--name", "ci"]);
    assert!(!missing.status.success());
    assert!(text(&missing.stderr).contains("accounts add"), "{}", text(&missing.stderr));

    let added = cli(&["accounts", "add", "Ada@Example.com"]);
    assert!(added.status.success(), "{}", text(&added.stderr));
    let ada = server.store().account_by_email("ada@example.com").unwrap().unwrap();
    assert_eq!(text(&added.stdout).trim(), ada.id);
    assert!(text(&added.stderr).is_empty(), "a policy admits ada");
    let again = cli(&["accounts", "add", "ada@example.com", "--json"]);
    assert_eq!(serde_json::from_slice::<Account>(&again.stdout).unwrap(), ada);

    let made = cli(&["accounts", "token", "create", "--email", "ada@example.com", "--name", "ci", "--scope", "push", "--expires", "30d"]);
    assert!(made.status.success(), "{}", text(&made.stderr));
    let secret = text(&made.stdout).trim().to_owned();
    let principal = server.auth().resolve_token(&secret).unwrap();
    assert_eq!(principal.account.id, ada.id);
    assert_eq!(principal.scope, ktrlr_cloud_server::auth::Scope::Push);

    let json = cli(&["accounts", "token", "create", "--email", "ada@example.com", "--name", "reader", "--json"]);
    let created: ktrlr_cloud_proto::TokenCreated = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(created.token.scope, "read");
    let expires: jiff::Timestamp = created.token.expires_at.as_deref().expect("a token expires unless asked not to").parse().unwrap();
    let days = (expires.as_second() - jiff::Timestamp::now().as_second()) / 86_400;
    assert!((89..=90).contains(&days), "the default is 90 days: {days}");

    let never = cli(&["accounts", "token", "create", "--email", "ada@example.com", "--name", "forever", "--expires", "never", "--json"]);
    assert!(never.status.success(), "{}", text(&never.stderr));
    let never: ktrlr_cloud_proto::TokenCreated = serde_json::from_slice(&never.stdout).unwrap();
    assert_eq!(never.token.expires_at, None);

    for (args, says) in [(&["--scope", "admin"][..], "read or push"), (&["--expires", "2w"][..], "expires_in")] {
        let mut all = vec!["accounts", "token", "create", "--email", "ada@example.com", "--name", "x"];
        all.extend_from_slice(args);
        let refused = cli(&all);
        assert!(!refused.status.success());
        assert!(text(&refused.stderr).contains(says), "{}", text(&refused.stderr));
    }

    let outsider = cli(&["accounts", "add", "eve@elsewhere.org"]);
    assert!(outsider.status.success());
    assert!(text(&outsider.stderr).contains("no policy"), "{}", text(&outsider.stderr));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_operator_disables_enables_and_deletes_accounts() {
    use ktrlr_cloud_proto::{DocumentKind, DocumentPush, ThreadCreate};
    use ktrlr_cloud_server::auth::Scope;
    use ktrlr_cloud_server::documents::sha256_hex;
    use ktrlr_cloud_server::store::PageAt;
    use ktrlr_cloud_server::threads::{Actor, Readers};

    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), r#"{"listen": "127.0.0.1:0", "policies": [{"name": "team", "matches": ["*@example.com"]}]}"#);
    let server = Server::start(dir.path(), None).await.unwrap();
    let cli = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_ktrlr-cloud")).arg("--data").arg(dir.path()).args(args).output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let store = server.store();
    let push = |account: &str, path: &str, content: &str| {
        store
            .push_document(
                account,
                &DocumentPush {
                    machine: "box".into(),
                    project: "shared".into(),
                    path: path.into(),
                    kind: DocumentKind::Markdown,
                    title: None,
                    content: content.into(),
                    sha256: sha256_hex(content.as_bytes()),
                    project_kind: None,
                },
                &Default::default(),
            )
            .unwrap()
            .document
    };
    let blob = |content: &str| -> bool { store.with(|c| c.query_row("SELECT COUNT(*) FROM blobs WHERE sha256 = ?1", [sha256_hex(content.as_bytes())], |r| r.get::<_, i64>(0))).unwrap() == 1 };

    let ada = store.create_account("ada@example.com").unwrap();
    let bo = store.create_account("bo@example.com").unwrap();
    let (token, _) = server.auth().mint_token(&ada.id, "hub", Scope::Push, "").unwrap();
    push(&ada.id, "mine.md", "# only ada");
    push(&ada.id, "same.md", "# both");
    let bos = push(&bo.id, "same.md", "# both");
    let doc = store.owned_doc(&bo.id, &bos.id).unwrap().unwrap();
    store
        .create_thread(
            &doc,
            &Actor { account_id: ada.id.clone(), token: None },
            &ThreadCreate { document_sha256: doc.sha256.clone(), anchor: None, body: "ada was here".into(), agent: None, person: false },
            1,
        )
        .unwrap();

    let disabled = cli(&["accounts", "disable", "Ada@example.com"]);
    assert!(disabled.status.success(), "{}", text(&disabled.stderr));
    assert!(server.auth().resolve_token(&token).is_err(), "refused at once");
    let enabled = cli(&["accounts", "enable", "ada@example.com"]);
    assert!(enabled.status.success(), "{}", text(&enabled.stderr));
    assert!(server.auth().resolve_token(&token).is_ok());
    assert!(!cli(&["accounts", "disable", "nobody@example.com"]).status.success());

    let unconfirmed = cli(&["accounts", "delete", "ada@example.com"]);
    assert!(!unconfirmed.status.success());
    assert!(text(&unconfirmed.stderr).contains("--yes"), "{}", text(&unconfirmed.stderr));
    assert!(store.account_by_email("ada@example.com").unwrap().is_some());

    let deleted = cli(&["accounts", "delete", "ada@example.com", "--yes"]);
    assert!(deleted.status.success(), "{}", text(&deleted.stderr));
    assert!(text(&deleted.stdout).contains("2 documents"), "{}", text(&deleted.stdout));
    assert!(store.account_by_email("ada@example.com").unwrap().is_none());
    assert!(server.auth().resolve_token(&token).is_err());
    assert!(!blob("# only ada"), "content only ada had goes");
    assert!(blob("# both"), "content bo's document names stays");
    let thread = store.threads(&doc.document_id, &Readers::SignedIn, &PageAt::first(10)).unwrap().items.remove(0);
    assert_eq!(thread.author.name, "someone", "ada's comment on bo's document stays");
    server.stop().await;
}

/// Half a request line, then nothing: the server closes the connection once `timeouts.headers` has passed, and not before.
#[tokio::test(flavor = "multi_thread")]
async fn half_a_request_line_is_closed_after_the_headers_timeout() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), r#"{"listen": "127.0.0.1:0", "timeouts": {"headers": 1}}"#);
    let server = Server::start(dir.path(), None).await.unwrap();
    let started = std::time::Instant::now();
    let mut stream = tokio::net::TcpStream::connect(server.local_addr()).await.unwrap();
    stream.write_all(b"GET /healt").await.unwrap();
    let mut answer = Vec::new();
    // The wait ends when the server closes; the limit only fails a test whose server never does.
    let closed = tokio::time::timeout(test_support::PATIENCE, stream.read_to_end(&mut answer)).await;
    assert!(closed.is_ok(), "the server never closed a connection that sent half a request line");
    // timing: a connection must not be cut off before the configured timeouts.headers of one second
    assert!(started.elapsed() >= Duration::from_secs(1), "closed after {:?}", started.elapsed());
    assert!(!String::from_utf8_lossy(&answer).contains("200 OK"), "half a request is no request");
    server.stop().await;
}

/// A request that is half read when `stop` is called still gets its whole answer, and `stop` returns only after it.
#[tokio::test(flavor = "multi_thread")]
async fn stop_lets_a_request_in_flight_finish_and_returns_after_it() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path()).await;
    let addr = server.local_addr();
    let body = r#"{"email": "ada@example.com"}"#;
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    // Expect: 100-continue makes the server say so once the handler starts reading the body: the request is in flight.
    let head = format!(
        "POST /api/v1/auth/code HTTP/1.1\r\nHost: {addr}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nExpect: 100-continue\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut interim = Vec::new();
    while !interim.ends_with(b"\r\n\r\n") {
        interim.push(stream.read_u8().await.unwrap());
    }
    assert!(String::from_utf8_lossy(&interim).starts_with("HTTP/1.1 100"), "{}", String::from_utf8_lossy(&interim));

    let stopping = tokio::spawn(server.stop());
    // The listener closes, then the open connections are told to finish.
    eventually("the listener to close", async || tokio::net::TcpStream::connect(addr).await.is_err()).await;
    assert!(!stopping.is_finished(), "stop returned with a request still in flight");

    stream.write_all(body.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 202"), "the request in flight got its answer: {answer}");
    tokio::time::timeout(test_support::PATIENCE, stopping).await.expect("stop returns once the request is answered").unwrap();
}
