//! The warning about swept share codes. Its own test binary: the log subscriber is the process's.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ktrlr_cloud_server::Server;
use ktrlr_cloud_server::config::FILE;
use share::mailbox::Mood;
use share::{Mailbox, MailboxChannel, MailboxError, Nameplate, WsMailbox};
use share_mailbox::{MailboxConfig, RateLimit, WidenAt};

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }

    fn warnings(&self) -> Vec<String> {
        self.text().lines().filter(|line| line.contains("share codes")).map(str::to_owned).collect()
    }
}

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Moves the paused clock, then lets every task that woke up run.
async fn pass(time: Duration) {
    tokio::time::advance(time).await;
    for _ in 0..1000 {
        tokio::task::yield_now().await;
    }
}

const MISSED: Nameplate = Nameplate(4242);

async fn miss(mailbox: &WsMailbox, times: usize) {
    for _ in 0..times {
        assert_eq!(mailbox.open(MISSED).await.err(), Some(MailboxError::Unknown));
    }
}

/// Opens a fresh code as its guest and fails the pairing.
async fn burn(mailbox: &WsMailbox) -> Nameplate {
    let (nameplate, mut host) = mailbox.allocate().await.unwrap();
    mailbox.open(nameplate).await.unwrap().close(Mood::Scary).await.unwrap();
    assert_eq!(host.recv().await.err(), Some(MailboxError::Closed));
    nameplate
}

#[tokio::test]
async fn missed_and_burned_codes_warn_once_a_minute_with_counts_only() {
    let log = Log::default();
    let writer = log.clone();
    // No time in the lines: its digits could look like a nameplate.
    tracing_subscriber::fmt().with_env_filter("info,ktrlr_cloud_server=trace,share_mailbox=trace").with_ansi(false).without_time().with_writer(move || writer.clone()).init();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), r#"{"listen": "127.0.0.1:0", "policies": [{"name": "team", "matches": ["*@example.com"]}]}"#).unwrap();
    // Five digits, so that a nameplate in the log could not pass for a count.
    let codes = MailboxConfig { rate: RateLimit { burst: 1000, ..RateLimit::default() }, five_digits_at: WidenAt { live: 0, misses: 0 }, ..MailboxConfig::default() };
    let server = Server::start_with(dir.path(), None, codes).await.unwrap();
    let mailbox = WsMailbox::new(format!("ws://{}/codes", server.local_addr()));

    // A paused clock jumps ahead whenever the runtime is idle, and a wait for a socket looks idle. This task keeps it busy.
    tokio::time::pause();
    let busy = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    let minute = Duration::from_secs(60);

    miss(&mailbox, 4).await;
    let mut burned = vec![burn(&mailbox).await];
    // Tokio rounds a timer up to its next millisecond, so every step from here on ends a second past the server's minute.
    pass(minute + Duration::from_secs(1)).await;
    assert_eq!(log.warnings(), Vec::<String>::new(), "a few wrong codes are no sweep");

    miss(&mailbox, 7).await;
    pass(minute / 2).await;
    miss(&mailbox, 7).await;
    assert_eq!(log.warnings(), Vec::<String>::new(), "not before the minute is over");
    pass(minute / 2).await;
    let warnings = log.warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("WARN") && warnings[0].contains("opens=14 misses=14 burns=0"), "{warnings:?}");

    pass(minute).await;
    assert_eq!(log.warnings().len(), 1, "a quiet minute warns of nothing");

    for _ in 0..5 {
        burned.push(burn(&mailbox).await);
    }
    pass(minute).await;
    let warnings = log.warnings();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(warnings[1].contains("opens=5 misses=0 burns=5"), "{warnings:?}");

    assert!(warnings.iter().all(|line| !line.contains("127.0.0.1")), "{warnings:?}");
    // The lines about the listener hold a port, which could read like a nameplate.
    let written: String = log.text().lines().filter(|line| !line.contains("addr=")).collect::<Vec<_>>().join("\n");
    for nameplate in burned.iter().chain([&MISSED]) {
        assert!(!written.contains(&nameplate.0.to_string()), "the log names {nameplate:?}: {written}");
    }
    busy.abort();
}
