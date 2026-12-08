//! The outbox over a real SMTP exchange: a fake relay on a local socket, retries, and the mail keys reloading live.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ktrlr_cloud_server::Server;
use ktrlr_cloud_server::config::FILE;

const PATIENCE: Duration = Duration::from_secs(20);

fn write_config(dir: &Path, json: &str) {
    let tmp = dir.join("cloud.json.tmp");
    std::fs::write(&tmp, json).unwrap();
    std::fs::rename(tmp, dir.join(FILE)).unwrap();
}

fn config(mail: &str) -> String {
    format!(
        r#"{{"listen": "127.0.0.1:0", "policies": [{{"name": "team", "matches": ["*@example.com"]}}]{mail}}}"#
    )
}

/// One SMTP conversation per connection, with no TLS and no AUTH. Keeps each message's envelope and data.
struct FakeRelay {
    addr: SocketAddr,
    messages: Arc<Mutex<Vec<String>>>,
}

impl FakeRelay {
    fn start() -> FakeRelay {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let messages = Arc::new(Mutex::new(Vec::new()));
        let kept = messages.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let kept = kept.clone();
                std::thread::spawn(move || converse(stream, &kept));
            }
        });
        FakeRelay { addr, messages }
    }

    fn messages(&self) -> Vec<String> {
        self.messages.lock().unwrap().clone()
    }
}

fn converse(stream: TcpStream, kept: &Mutex<Vec<String>>) {
    let mut out = stream.try_clone().unwrap();
    let mut lines = BufReader::new(stream);
    let mut reply = |text: &str| out.write_all(format!("{text}\r\n").as_bytes()).is_ok();
    reply("220 relay.test ESMTP");
    let mut message = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let command = line.trim_end().to_ascii_uppercase();
        if command.starts_with("EHLO") || command.starts_with("HELO") {
            reply("250 relay.test");
        } else if command.starts_with("MAIL FROM") || command.starts_with("RCPT TO") {
            message.push_str(line.trim_end());
            message.push('\n');
            reply("250 OK");
        } else if command == "DATA" {
            reply("354 go ahead");
            loop {
                line.clear();
                if lines.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                if line == ".\r\n" {
                    break;
                }
                message.push_str(&line);
            }
            kept.lock().unwrap().push(std::mem::take(&mut message));
            reply("250 queued");
        } else if command == "QUIT" {
            reply("221 bye");
            return;
        } else if command == "RSET" || command == "NOOP" {
            reply("250 OK");
        } else {
            reply("502 not here");
        }
    }
}

async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < PATIENCE, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// (attempts, last_error, sent) of the newest mail.
fn outbox(server: &Server) -> Option<(i64, Option<String>, bool)> {
    server
        .store()
        .with(|c| {
            c.query_row(
                "SELECT attempts, last_error, sent_at IS NOT NULL FROM mail_outbox ORDER BY created_at DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
        })
        .ok()
}

fn ask_code(server: &Server, email: &str) {
    server.auth().start_sign_in(email).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_send_is_retried_and_fixing_the_relay_sends_at_once() {
    let dir = tempfile::tempdir().unwrap();
    // A port nothing listens on: the relay is down.
    let dead = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    write_config(
        dir.path(),
        &config(&format!(
            r#", "smtp": {{"url": "smtp://{dead}", "from": "ktrlr cloud <cloud@example.com>"}}"#
        )),
    );
    let server = Server::start(dir.path(), None).await.unwrap();
    ask_code(&server, "ada@example.com");
    eventually("a failed attempt", || {
        outbox(&server)
            .is_some_and(|(attempts, error, sent)| attempts >= 1 && error.is_some() && !sent)
    })
    .await;
    let (attempts, ..) = outbox(&server).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        outbox(&server).unwrap().0,
        attempts,
        "the next try waits out the backoff"
    );

    let relay = FakeRelay::start();
    write_config(
        dir.path(),
        &config(&format!(
            r#", "smtp": {{"url": "smtp://{}", "from": "ktrlr cloud <cloud@example.com>"}}"#,
            relay.addr
        )),
    );
    eventually("the mail to go out", || {
        outbox(&server).is_some_and(|(_, _, sent)| sent)
    })
    .await;
    let messages = relay.messages();
    assert_eq!(messages.len(), 1);
    let message = &messages[0];
    assert!(message.contains("RCPT TO:<ada@example.com>"), "{message}");
    assert!(
        message.contains("From: \"ktrlr cloud\" <cloud@example.com>")
            || message.contains("From: ktrlr cloud <cloud@example.com>"),
        "{message}"
    );
    assert!(
        message.contains("Subject: Your ktrlr cloud sign-in code"),
        "{message}"
    );
    let code_line = message
        .lines()
        .map(str::trim)
        .find(|l| l.len() == 8 && l.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or_else(|| panic!("no code in {message}"));
    server
        .auth()
        .verify("ada@example.com", code_line, "1.1.1.1")
        .unwrap();

    // A new mail goes out at once, with no backoff left over.
    ask_code(&server, "bob@example.com");
    eventually("the second mail", || relay.messages().len() == 2).await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_relay_mail_waits_and_dev_log_mail_turns_on_live() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), &config(""));
    let server = Server::start(dir.path(), None).await.unwrap();
    ask_code(&server, "ada@example.com");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        outbox(&server),
        Some((0, None, false)),
        "with nowhere to send, the mail waits untouched"
    );

    write_config(dir.path(), &config(r#", "dev_log_mail": true"#));
    eventually("the logged mail to count as sent", || {
        outbox(&server).is_some_and(|(_, _, sent)| sent)
    })
    .await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sweep_drops_sent_mail() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), &config(r#", "dev_log_mail": true"#));
    let server = Server::start(dir.path(), None).await.unwrap();
    ask_code(&server, "ada@example.com");
    eventually("the mail to go out", || {
        outbox(&server).is_some_and(|(_, _, sent)| sent)
    })
    .await;
    server.auth().sweep().unwrap();
    assert_eq!(
        outbox(&server),
        None,
        "sent mail holds a live code: it goes"
    );
    server.stop().await;
}
