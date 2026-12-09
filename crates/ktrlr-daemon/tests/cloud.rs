//! Ktrlr Cloud from the daemon: every call `cloud_client` makes, against a real `ktrlr-cloud` server in this process, through the
//! `cloud.*` ops over the socket. The two-machine push is in `crates/ktrl/tests/two_machines.rs`.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ktrlr_cloud_server::Server;
use ktrlr_cloud_server::auth::Scope;
use ktrlr_cloud_server::store::PageAt;
use ktrlr_cloud_server::threads::Readers;
use ktrlr_daemon::{Daemon, DaemonOptions, Listener, Stream};
use ktrlr_proto::{GENERATION, Paths};
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(30);

struct Cloud {
    runtime: tokio::runtime::Runtime,
    server: Option<Server>,
    _data: tempfile::TempDir,
}

impl Cloud {
    fn start() -> Self {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("cloud.json"), r#"{"listen": "127.0.0.1:0", "policies": [{"name": "team", "matches": ["*@example.com"]}]}"#).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let server = runtime.block_on(Server::start(data.path(), None)).unwrap();
        Cloud { runtime, server: Some(server), _data: data }
    }

    fn server(&self) -> &Server {
        self.server.as_ref().unwrap()
    }

    fn url(&self) -> String {
        format!("http://{}", self.server().local_addr())
    }

    /// A token for `email`'s account, made as the operator CLI makes one.
    fn token(&self, email: &str, scope: Scope) -> String {
        let account = self.server().store().create_account(email).unwrap();
        self.server().auth().mint_token(&account.id, "hub", scope, "").unwrap().0
    }

    fn documents(&self, email: &str) -> Vec<ktrlr_cloud_proto::Document> {
        let account = self.server().store().account_by_email(email).unwrap().unwrap();
        self.server().store().documents(&account.id, &PageAt::first(1000)).unwrap().items
    }
}

impl Drop for Cloud {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            self.runtime.block_on(server.stop());
        }
    }
}

struct Harness {
    paths: Paths,
    daemon: Daemon,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn start() -> Self {
        Self::start_with(|_| {})
    }

    /// Runs `seed` on the paths before the daemon opens them.
    fn start_with(seed: impl FnOnce(&Paths)) -> Self {
        let tmp = if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() };
        let dir = tempfile::Builder::new().prefix("kc").tempdir_in(tmp).unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        std::fs::create_dir_all(&paths.config_home).unwrap();
        seed(&paths);
        let mut options = DaemonOptions::new(paths.clone());
        options.built_in_plugin = false;
        let daemon = Daemon::open(options).unwrap();
        let listener = Listener::bind(&paths.socket).unwrap();
        let serving = daemon.clone();
        std::thread::spawn(move || serving.serve(listener));
        Harness { paths, daemon, _dir: dir }
    }

    fn conn(&self) -> Conn {
        let stream = Stream::connect(&self.paths.socket).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut conn = Conn { reader: BufReader::new(stream.try_clone().unwrap()), stream, next_id: 0 };
        conn.call("hello", json!({"generation": GENERATION})).unwrap();
        conn
    }

    fn drive(&self, relative: &str, text: &str) {
        let path = self.paths.data_home.join("drive").join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn token_file(&self) -> PathBuf {
        self.paths.config_home.join("cloud-token")
    }

    fn daemon_json(&self) -> PathBuf {
        self.paths.config_home.join("daemon.json")
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.daemon.stop();
    }
}

struct Conn {
    stream: Stream,
    reader: BufReader<Stream>,
    next_id: u64,
}

impl Conn {
    fn read(&mut self) -> Value {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).expect("a line before the read timeout");
        assert!(n > 0, "the connection closed");
        serde_json::from_str(&line).unwrap()
    }

    /// A connection that proves it runs in session `id` with its `KTRLR_TOKEN`.
    fn as_session(paths: &Paths, id: &str, token: &str) -> Conn {
        let stream = Stream::connect(&paths.socket).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut conn = Conn { reader: BufReader::new(stream.try_clone().unwrap()), stream, next_id: 0 };
        conn.call("hello", json!({"generation": GENERATION, "caller": id, "token": token})).unwrap();
        conn
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.next_id += 1;
        let id = self.next_id;
        writeln!(self.stream, "{}", json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
        loop {
            let mut reply = self.read();
            if reply["id"] != json!(id) {
                continue;
            }
            return match reply.get_mut("error") {
                Some(error) => Err(error.take()),
                None => Ok(reply["result"].take()),
            };
        }
    }

    fn event_until(&mut self, kind: &str) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            let line = self.read();
            if line["method"] == "event" && line["params"]["type"] == kind {
                return line["params"]["data"].clone();
            }
        }
        panic!("no {kind} event");
    }
}

fn message(error: &Value) -> &str {
    error["message"].as_str().unwrap_or_default()
}

#[test]
fn login_status_push_and_logout_against_the_real_server() {
    let cloud = Cloud::start();
    let h = Harness::start();
    let mut conn = h.conn();
    h.drive("shared/plan.md", "---\ntitle: The plan\n---\n# Plan\n");
    h.drive("shared/page.html", "<!doctype html><title>Page</title><p>hi</p>");
    h.drive("shared/dot.png", "\u{89}PNG");

    let status = conn.call("cloud.status", json!({})).unwrap();
    assert!(status["error"].as_str().unwrap().contains("cloud.url is not set"), "{status}");
    assert_eq!(status["has_token"], false);

    // A refused token saves nothing.
    let refused = conn.call("cloud.login", json!({"url": cloud.url(), "token": "kc_wrong"})).unwrap_err();
    assert!(message(&refused).contains("refused the token") && message(&refused).contains("nothing was saved"), "{refused}");
    assert!(!h.token_file().exists());
    assert!(!std::fs::read_to_string(h.daemon_json()).unwrap_or_default().contains("cloud"), "no cloud.url saved");

    // GET /api/v1/me
    let token = cloud.token("ada@example.com", Scope::Push);
    let login = conn.call("cloud.login", json!({"url": format!("{}/", cloud.url()), "token": token})).unwrap();
    assert_eq!((login["url"].as_str(), login["account"]["email"].as_str()), (Some(cloud.url().as_str()), Some("ada@example.com")), "{login}");
    assert!(!login.to_string().contains(&token), "no reply carries the token");
    assert_eq!(std::fs::read_to_string(h.token_file()).unwrap().trim(), token);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(h.token_file()).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(h.daemon_json()).unwrap()).unwrap();
    assert_eq!(saved["cloud"], json!({"url": cloud.url()}));
    let status = conn.call("cloud.status", json!({})).unwrap();
    assert_eq!((status["account"]["email"].as_str(), status["error"].as_str()), (Some("ada@example.com"), None), "{status}");

    // PUT /api/v1/documents
    let pushed = conn.call("cloud.push", json!({"project": "local/drive/shared", "path": "plan.md"})).unwrap();
    assert_eq!((pushed["skipped"].as_bool(), pushed["changed"].as_bool(), pushed["version"].as_u64()), (Some(false), Some(true), Some(1)), "{pushed}");
    assert_eq!((pushed["machine"].as_str(), pushed["project"].as_str()), (Some("local"), Some("local/drive/shared")));
    let document = pushed["document"].as_str().unwrap().to_owned();
    assert_eq!(pushed["url"], format!("{}/documents/{document}", cloud.url()));
    let on_server = cloud.documents("ada@example.com");
    assert_eq!(on_server.len(), 1);
    let source = &on_server[0];
    assert_eq!((source.project.as_str(), source.path.as_str(), source.title.as_deref()), ("shared", "plan.md", Some("The plan")));
    assert!(source.machine != "local" && !source.machine.is_empty(), "the hub's own documents go up under its host name, not `local`: {}", source.machine);
    assert_eq!(
        cloud.server().store().document_content(&cloud.server().store().account_by_email("ada@example.com").unwrap().unwrap().id, &document).unwrap().as_deref(),
        Some("---\ntitle: The plan\n---\n# Plan\n"),
        "the file goes up byte for byte, front matter included"
    );

    let again = conn.call("cloud.push", json!({"project": "local/drive/shared", "path": "plan.md"})).unwrap();
    assert_eq!((again["skipped"].as_bool(), again["changed"].as_bool(), again["document"].as_str()), (Some(true), Some(false), Some(document.as_str())), "unchanged content is skipped: {again}");
    let forced = conn.call("cloud.push", json!({"project": "local/drive/shared", "path": "plan.md", "force": true})).unwrap();
    assert_eq!((forced["skipped"].as_bool(), forced["changed"].as_bool(), forced["version"].as_u64()), (Some(false), Some(false), Some(1)), "the server already had it: {forced}");

    h.drive("shared/plan.md", "# Plan, edited\n");
    let edited = conn.call("cloud.push", json!({"project": "local/drive/shared", "path": "plan.md"})).unwrap();
    assert_eq!((edited["changed"].as_bool(), edited["version"].as_u64(), edited["document"].as_str()), (Some(true), Some(2), Some(document.as_str())), "{edited}");
    let page = conn.call("cloud.push", json!({"project": "local/drive/shared", "path": "page.html"})).unwrap();
    assert_eq!(page["changed"], true, "{page}");
    assert_eq!(cloud.documents("ada@example.com").len(), 2);

    let image = conn.call("cloud.push", json!({"project": "local/drive/shared", "path": "dot.png"})).unwrap_err();
    assert!(message(&image).contains("only Markdown and HTML"), "{image}");
    let bare = conn.call("cloud.push", json!({"project": "shared", "path": "plan.md"})).unwrap_err();
    assert!(message(&bare).contains("not a Drive project id"), "{bare}");

    let status = conn.call("cloud.status", json!({})).unwrap();
    let uploads = status["uploads"].as_array().unwrap();
    assert_eq!(uploads.len(), 2, "{status}");
    assert!(uploads.iter().all(|u| u["machine"] == "local" && u["project"] == "local/drive/shared" && u["server"] == cloud.url()), "{status}");
    assert_eq!(conn.call("cloud.status", json!({"machine": "box"})).unwrap()["uploads"], json!([]));

    // PUT /api/v1/documents/{id}/share, after a push the server already has.
    let shared = conn.call("cloud.share", json!({"project": "local/drive/shared", "path": "plan.md"})).unwrap();
    assert_eq!((shared["document"].as_str(), shared["pushed"].as_bool(), shared.get("expires_at")), (Some(document.as_str()), Some(false), None), "{shared}");
    let link = shared["url"].as_str().unwrap().to_owned();
    let slug = link.strip_prefix(&format!("{}/s/", cloud.url())).expect("a /s/ link on the server").to_owned();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    assert_eq!(cloud.server().store().shared_document(&slug, now).unwrap().unwrap().document.content, "# Plan, edited\n");
    let later = conn.call("cloud.share", json!({"project": "local/drive/shared", "path": "plan.md", "expires": "7d"})).unwrap();
    assert_eq!(later["url"], link, "sharing again keeps the link: {later}");
    assert!(later["expires_at"].is_string(), "{later}");
    let bad = conn.call("cloud.share", json!({"project": "local/drive/shared", "path": "plan.md", "expires": "90d"})).unwrap_err();
    assert!(message(&bad).contains("expires"), "{bad}");

    // A share of a document the server lacks pushes it first.
    h.drive("shared/new.md", "# New\n");
    let fresh = conn.call("cloud.share", json!({"project": "local/drive/shared", "path": "new.md", "expires": "1d"})).unwrap();
    assert_eq!(fresh["pushed"], true, "{fresh}");
    assert_eq!(cloud.documents("ada@example.com").len(), 3);

    // GET /api/v1/shares
    let listed = conn.call("cloud.shares", json!({})).unwrap();
    let links = listed["shares"].as_array().unwrap();
    assert_eq!(links.len(), 2, "{listed}");
    let plan = links.iter().find(|l| l["path"] == "plan.md").unwrap();
    assert_eq!(
        (plan["url"].as_str(), plan["project"].as_str(), plan["machine"].as_str(), plan["from_this_hub"].as_bool()),
        (Some(link.as_str()), Some("local/drive/shared"), Some("local"), Some(true)),
        "{listed}"
    );
    assert_eq!(conn.call("cloud.shares", json!({"machine": "box"})).unwrap()["shares"], json!([]));

    // DELETE /api/v1/documents/{id}/share
    let revoked = conn.call("cloud.unshare", json!({"project": "local/drive/shared", "path": "plan.md"})).unwrap();
    assert_eq!(revoked["document"], document.as_str(), "{revoked}");
    assert!(cloud.server().store().shared_document(&slug, now).unwrap().is_none(), "the link is gone");
    assert_eq!(conn.call("cloud.shares", json!({})).unwrap()["shares"].as_array().unwrap().len(), 1);
    conn.call("cloud.unshare", json!({"project": "local/drive/shared", "path": "plan.md"})).expect("revoking twice is fine");
    let never = conn.call("cloud.unshare", json!({"project": "local/drive/shared", "path": "never-pushed.md"})).unwrap_err();
    assert!(message(&never).contains("never pushed"), "{never}");

    // A read token signs in but cannot push, and the refusal changes nothing.
    let reader = cloud.token("bo@example.com", Scope::Read);
    let login = conn.call("cloud.login", json!({"token": reader})).unwrap();
    assert_eq!(login["account"]["email"], "bo@example.com");
    assert_eq!(conn.call("cloud.status", json!({})).unwrap()["uploads"], json!([]), "another account's uploads are forgotten");
    let refused = conn.call("cloud.push", json!({"project": "local/drive/shared", "path": "plan.md"})).unwrap_err();
    assert!(message(&refused).contains("403") && message(&refused).contains("nothing changed"), "{refused}");
    assert!(cloud.documents("bo@example.com").is_empty());

    // DELETE /api/v1/tokens/self: a copy of the token file left anywhere stops working.
    let logout = conn.call("cloud.logout", json!({})).unwrap();
    assert_eq!((logout["removed"].as_bool(), logout["revoked"].as_bool(), logout.get("revoke_error")), (Some(true), Some(true), None), "{logout}");
    assert!(!h.token_file().exists());
    let old = ureq::get(format!("{}/api/v1/me", cloud.url())).header("Authorization", format!("Bearer {reader}")).call();
    assert!(matches!(old, Err(ureq::Error::StatusCode(401))), "the old token gets 401: {old:?}");
    let again = conn.call("cloud.logout", json!({})).unwrap();
    assert_eq!((again["removed"].as_bool(), again["revoked"].as_bool()), (Some(false), Some(false)), "{again}");
    // A token the server already refuses goes without an error.
    std::fs::write(h.token_file(), format!("{reader}\n")).unwrap();
    let stale = conn.call("cloud.logout", json!({})).unwrap();
    assert_eq!((stale["removed"].as_bool(), stale["revoked"].as_bool(), stale.get("revoke_error")), (Some(true), Some(false), None), "{stale}");
    let signed_out = conn.call("cloud.push", json!({"project": "local/drive/shared", "path": "plan.md"})).unwrap_err();
    assert!(message(&signed_out).contains("no Ktrlr Cloud token"), "{signed_out}");
}

#[test]
fn a_deleted_copy_goes_from_the_server_and_the_next_push_uploads_it_again() {
    let cloud = Cloud::start();
    let h = Harness::start();
    let mut conn = h.conn();
    h.drive("shared/plan.md", "# Plan\n");
    h.drive("shared/notes.md", "# Notes\n");
    let token = cloud.token("ada@example.com", Scope::Push);
    conn.call("cloud.login", json!({"url": cloud.url(), "token": token})).unwrap();
    let target = json!({"project": "local/drive/shared", "path": "plan.md"});
    let first = conn.call("cloud.push", target.clone()).unwrap();
    let document = first["document"].as_str().unwrap().to_owned();
    conn.call("cloud.share", target.clone()).unwrap();
    conn.call("cloud.push", json!({"project": "local/drive/shared", "path": "notes.md"})).unwrap();

    // DELETE /api/v1/documents/{id}
    let deleted = conn.call("cloud.delete", target.clone()).unwrap();
    assert_eq!((deleted["document"].as_str(), deleted["deleted"].as_bool(), deleted["machine"].as_str()), (Some(document.as_str()), Some(true), Some("local")), "{deleted}");
    assert_eq!(cloud.documents("ada@example.com").iter().map(|d| d.path.as_str()).collect::<Vec<_>>(), ["notes.md"], "only that document went");
    assert_eq!(conn.call("cloud.shares", json!({})).unwrap()["shares"], json!([]), "its link went with it");
    let uploads = conn.call("cloud.status", json!({})).unwrap()["uploads"].clone();
    assert_eq!(uploads.as_array().unwrap().iter().map(|u| u["path"].as_str().unwrap()).collect::<Vec<_>>(), ["notes.md"], "the hub forgot it: {uploads}");
    let again = conn.call("cloud.delete", target.clone()).unwrap_err();
    assert!(message(&again).contains("never pushed"), "{again}");

    let repushed = conn.call("cloud.push", target.clone()).unwrap();
    assert_eq!((repushed["skipped"].as_bool(), repushed["changed"].as_bool(), repushed["version"].as_u64()), (Some(false), Some(true), Some(1)), "unchanged content goes up again: {repushed}");
    assert_ne!(repushed["document"], document.as_str(), "as a new document");

    // A delete on the web leaves this hub's record behind: status marks it, and a push does not skip it.
    let account = cloud.server().store().account_by_email("ada@example.com").unwrap().unwrap();
    assert!(cloud.server().store().delete_document(&account.id, repushed["document"].as_str().unwrap()).unwrap());
    let status = conn.call("cloud.status", json!({})).unwrap();
    let missing: Vec<(&str, bool)> = status["uploads"].as_array().unwrap().iter().map(|u| (u["path"].as_str().unwrap(), u["missing"].as_bool().unwrap())).collect();
    assert!(missing.contains(&("plan.md", true)) && missing.contains(&("notes.md", false)), "{status}");
    let restored = conn.call("cloud.push", target.clone()).unwrap();
    assert_eq!((restored["skipped"].as_bool(), restored["changed"].as_bool()), (Some(false), Some(true)), "{restored}");
    assert_eq!(cloud.documents("ada@example.com").len(), 2);
    let status = conn.call("cloud.status", json!({})).unwrap();
    assert!(status["uploads"].as_array().unwrap().iter().all(|u| u["missing"] == false), "{status}");
    let skipped = conn.call("cloud.push", target.clone()).unwrap();
    assert_eq!(skipped["skipped"], true, "a copy the server holds is still skipped: {skipped}");

    // Deleted on the web, then deleted here: the hub forgets it and says the server had nothing.
    let account_id = account.id.clone();
    assert!(cloud.server().store().delete_document(&account_id, restored["document"].as_str().unwrap()).unwrap());
    let gone = conn.call("cloud.delete", target).unwrap();
    assert_eq!(gone["deleted"], false, "{gone}");
}

#[test]
fn a_server_that_does_not_answer_fails_fast_and_records_nothing() {
    let h = Harness::start();
    let mut conn = h.conn();
    h.drive("shared/plan.md", "# Plan\n");
    // A port that was free a moment ago: nothing listens there.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    std::fs::write(h.daemon_json(), json!({"cloud": {"url": format!("http://127.0.0.1:{port}")}}).to_string()).unwrap();
    std::fs::write(h.token_file(), "kc_any\n").unwrap();
    let started = Instant::now();
    let deadline = Instant::now() + TIMEOUT;
    let error = loop {
        match conn.call("cloud.push", json!({"project": "local/drive/shared", "path": "plan.md"})) {
            Err(e) if message(&e).contains("did not answer") => break e,
            other => {
                assert!(Instant::now() < deadline, "the config never applied: {other:?}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    assert!(message(&error).contains("pushing again is safe"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(conn.call("cloud.status", json!({})).unwrap()["uploads"], json!([]));

    // Signing out works with the server down; the reply says the token is still live there.
    let logout = conn.call("cloud.logout", json!({})).unwrap();
    assert_eq!((logout["removed"].as_bool(), logout["revoked"].as_bool()), (Some(true), Some(false)), "{logout}");
    assert!(logout["revoke_error"].as_str().unwrap().contains("account page"), "{logout}");
    assert!(!h.token_file().exists());
}

#[test]
fn cloud_settings_in_daemon_json_apply_live_and_a_bad_edit_keeps_the_last_good_ones() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    let other_token = h.paths.config_home.join("tokens/cloud");
    std::fs::create_dir_all(other_token.parent().unwrap()).unwrap();
    std::fs::write(&other_token, "kc_other\n").unwrap();

    std::fs::write(h.daemon_json(), json!({"cloud": {"url": "https://cloud.example.com/", "token_file": other_token}}).to_string()).unwrap();
    sub.event_until("config.changed");
    let status = conn.call("cloud.status", json!({})).unwrap();
    assert_eq!(
        (status["url"].as_str(), status["token_file"].as_str(), status["has_token"].as_bool()),
        (Some("https://cloud.example.com"), other_token.to_str(), Some(true)),
        "applied without a restart: {status}"
    );

    std::fs::write(h.daemon_json(), json!({"cloud": {"url": "http://cloud.example.com"}}).to_string()).unwrap();
    let invalid = sub.event_until("config.invalid");
    assert!(invalid["error"].as_str().unwrap().contains("cloud.url"), "{invalid}");
    assert_eq!(conn.call("cloud.status", json!({})).unwrap()["url"], "https://cloud.example.com", "the last good config stays");

    std::fs::write(h.daemon_json(), json!({"cloud": {"url": "https://cloud.example.com", "pull_minutes": 0, "inbox": "in-cloudnews"}}).to_string()).unwrap();
    sub.event_until("config.changed");
    let status = conn.call("cloud.status", json!({})).unwrap();
    assert_eq!((status["pull_minutes"].as_u64(), status["inbox"].as_str()), (Some(0), Some("in-cloudnews")), "{status}");
    std::fs::write(h.daemon_json(), json!({"cloud": {"url": "https://cloud.example.com", "pull_minutes": -1}}).to_string()).unwrap();
    sub.event_until("config.invalid");
    assert_eq!(conn.call("cloud.status", json!({})).unwrap()["inbox"], "in-cloudnews", "the last good config stays");

    std::fs::write(h.daemon_json(), "{}").unwrap();
    sub.event_until("config.changed");
    let status = conn.call("cloud.status", json!({})).unwrap();
    assert_eq!((status["url"].clone(), status["token_file"].as_str()), (Value::Null, h.token_file().to_str()), "{status}");
    assert_eq!((status["pull_minutes"].as_u64(), status.get("inbox")), (Some(5), None), "{status}");
}

/// An active session with a known `KTRLR_TOKEN`, written before the daemon starts: what an agent terminal of a real session proves.
fn seed_agent_session(paths: &Paths, id: &str, name: &str, token: &str) {
    use sha2::{Digest, Sha256};
    std::fs::create_dir_all(&paths.data_home).unwrap();
    let mut store = sessions::SessionStore::open(&paths.data_home.join("sessions.db")).unwrap();
    let mut session = sessions::new_session(id.into(), name.into(), String::new(), String::new(), false, Default::default(), sessions::Timestamp::now());
    session.state = sessions::State::Active;
    session.token_hash = Some(Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect());
    store.save(&session).unwrap();
}

#[test]
fn cloud_threads_come_home_and_an_agent_replies_under_its_session_name() {
    let cloud = Cloud::start();
    let agent_token = "a".repeat(64);
    let h = Harness::start_with(|paths| seed_agent_session(paths, "s-fixdates", "fix-dates", &agent_token));
    let mut conn = h.conn();
    let plan = "# Plan\n\nShip it on Friday.\n";
    h.drive("shared/plan.md", plan);
    let token = cloud.token("ada@example.com", Scope::Push);
    conn.call("cloud.login", json!({"url": cloud.url(), "token": token})).unwrap();
    let pushed = conn.call("cloud.push", json!({"project": "local/drive/shared", "path": "plan.md"})).unwrap();
    let document = pushed["document"].as_str().unwrap().to_owned();

    // A reader comments in the web.
    let store = cloud.server().store();
    let ada = store.account_by_email("ada@example.com").unwrap().unwrap();
    let bea = store.create_account("bea@example.com").unwrap();
    let doc = store.owned_doc(&ada.id, &document).unwrap().unwrap();
    let bea = ktrlr_cloud_server::threads::Actor { account_id: bea.id, token: None };
    let anchor = ktrlr_cloud_proto::Anchor { start_line: 3, end_line: 3, quote: "Ship it on Friday.".into(), ..Default::default() };
    let create = ktrlr_cloud_proto::ThreadCreate { document_sha256: doc.sha256.clone(), anchor: Some(anchor), body: "Why Friday?".into(), agent: None, person: false };
    let thread = store.create_thread(&doc, &bea, &create, 1_000).unwrap();

    let inbox = conn.call("inbox.create", json!({"title": "Cloud"})).unwrap()["id"].as_str().unwrap().to_owned();
    let mut config: Value = serde_json::from_str(&std::fs::read_to_string(h.daemon_json()).unwrap()).unwrap();
    config["cloud"]["inbox"] = json!(inbox);
    std::fs::write(h.daemon_json(), config.to_string()).unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while conn.call("cloud.status", json!({})).unwrap()["inbox"] != json!(inbox) {
        assert!(Instant::now() < deadline, "cloud.inbox never applied");
        std::thread::sleep(Duration::from_millis(50));
    }

    // GET /api/v1/documents/{id}/threads
    let mut events = h.conn();
    events.call("events.subscribe", json!({"topics": ["drive"]})).unwrap();
    let pulled = conn.call("cloud.pull_comments", json!({})).unwrap();
    assert_eq!(pulled["documents"], json!([{"machine": "local", "project": "local/drive/shared", "path": "plan.md", "document": document, "threads": 1, "new": 1}]), "{pulled}");
    events.event_until("drive.comments_changed");
    let listed = conn.call("drive.comments", json!({"project": "local/drive/shared", "path": "plan.md"})).unwrap();
    let review = &listed["reviews"][0];
    assert_eq!((review["status"].as_str(), review["author"].as_str(), review["cloud"]["thread"].as_str()), (Some("open"), Some("bea"), Some(thread.id.as_str())), "{listed}");
    let root = &review["comments"][0];
    assert_eq!((root["text"].as_str(), root["start_line"].as_u64(), root["quote"].as_str()), (Some("Why Friday?"), Some(3), Some("Ship it on Friday.")), "{root}");
    let again = conn.call("cloud.pull_comments", json!({"project": "local/drive/shared", "path": "plan.md"})).unwrap();
    assert_eq!(again["documents"][0]["new"], 0, "nothing new the second time: {again}");
    let items = conn.call("inbox_item.list", json!({"inbox": inbox})).unwrap();
    let posted = items["items"].as_array().unwrap();
    assert_eq!(posted.len(), 1, "one item for the new comment, none for the pull that found nothing: {items}");
    assert_eq!((posted[0]["title"].as_str(), posted[0]["url"].as_str()), (Some("bea commented on plan.md"), Some(format!("{}/documents/{document}", cloud.url()).as_str())), "{items}");

    // POST /api/v1/documents/{id}/threads/{thread}/comments, under the session's name.
    let mut agent = Conn::as_session(&h.paths, "s-fixdates", &agent_token);
    let replied = agent.call("cloud.reply", json!({"project": "local/drive/shared", "path": "plan.md", "thread": thread.id, "text": "Moved it to Monday."})).unwrap();
    assert_eq!(replied["agent"], "fix-dates", "{replied}");
    let on_server = store.threads(&document, &Readers::SignedIn, &PageAt::first(1000)).unwrap().items;
    let reply = on_server[0].comments.last().unwrap();
    assert_eq!((reply.body.as_str(), reply.author.as_ref().unwrap().agent.as_deref()), ("Moved it to Monday.", Some("fix-dates")), "the web shows the session's name");
    let listed = conn.call("drive.comments", json!({"project": "local/drive/shared", "path": "plan.md"})).unwrap();
    let comments = listed["reviews"][0]["comments"].as_array().unwrap();
    assert_eq!((comments.len(), comments[1]["cloud"]["agent"].as_str()), (2, Some("fix-dates")), "the reply is home at once: {listed}");
    let person = conn.call("cloud.reply", json!({"project": "local/drive/shared", "path": "plan.md", "thread": thread.id, "text": "Thanks."})).unwrap();
    assert_eq!(person.get("agent"), None, "a caller that proved no session is the person: {person}");
    let theirs = store.threads(&document, &Readers::SignedIn, &PageAt::first(1000)).unwrap().items[0].comments.last().unwrap().clone();
    assert_eq!((theirs.body.as_str(), theirs.author.as_ref().unwrap().agent.as_deref()), ("Thanks.", None), "the web shows it as the person's, with no badge");
    assert_eq!(conn.call("cloud.pull_comments", json!({})).unwrap()["documents"][0]["new"], 0, "the hub's own replies are not news");
    assert_eq!(conn.call("inbox_item.list", json!({"inbox": inbox})).unwrap()["items"].as_array().unwrap().len(), 1, "nor do they post");

    // PATCH /api/v1/documents/{id}/threads/{thread}
    let resolved = agent.call("cloud.resolve", json!({"project": "local/drive/shared", "path": "plan.md", "thread": thread.id})).unwrap();
    assert_eq!(resolved["resolved"], true, "{resolved}");
    let listed = conn.call("drive.comments", json!({"project": "local/drive/shared", "path": "plan.md", "status": ["dismissed"]})).unwrap();
    assert_eq!(listed["reviews"][0]["cloud"]["resolved_by"], "ada", "{listed}");
    let reopened = conn.call("cloud.resolve", json!({"project": "local/drive/shared", "path": "plan.md", "thread": thread.id, "reopen": true})).unwrap();
    assert_eq!(reopened["resolved"], false);

    let missing = conn.call("cloud.reply", json!({"project": "local/drive/shared", "path": "plan.md", "thread": "th-nope", "text": "x"})).unwrap_err();
    assert!(message(&missing).contains("404") && message(&missing).contains("nothing was posted"), "{missing}");
    let never = conn.call("cloud.pull_comments", json!({"project": "local/drive/shared", "path": "other.md"})).unwrap_err();
    assert!(message(&never).contains("never pushed"), "{never}");
}
