//! A client that starts the daemon while another daemon holds `daemon.lock` with no socket: one still starting after its starter
//! gave up, or one that is stopping. The daemon the client spawns loses the lock and exits; the client must wait, not fail
//! (the machines tests failed on that under load: t-cu54okgk).

use std::fs::OpenOptions;
use std::time::{Duration, Instant};

use ktrlr_client::Launcher;
use ktrlr_proto::Paths;
use serde_json::json;

const KTRL: &str = env!("CARGO_BIN_EXE_ktrl");

#[test]
fn a_client_waits_while_another_daemon_holds_the_lock_and_starts_one_once_it_lets_go() {
    // Short: the socket path must fit sun_path, and macOS's own temp folder is long.
    let tmp = if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() };
    let dir = tempfile::Builder::new().prefix("kr").tempdir_in(tmp).unwrap();
    let root = dir.path();
    let paths = Paths { config_home: root.join("config"), data_home: root.join("data"), run_dir: root.join("data/run"), socket: root.join("data/run/daemon.sock") };
    // SAFETY: the only test in this binary; the daemons it starts inherit these. An `hc` that does not exist keeps them off
    // the real core and its machines.
    unsafe {
        std::env::set_var("KTRLR_HC", root.join("no-hc"));
        std::env::set_var("KTRLR_HC_SESSION", "ktrl-start-race-test");
    }
    std::fs::create_dir_all(&paths.run_dir).unwrap();
    let held = OpenOptions::new().create(true).truncate(false).write(true).open(paths.run_dir.join("daemon.lock")).unwrap();
    held.lock().unwrap();

    let client_paths = paths.clone();
    let client = std::thread::spawn(move || {
        let launcher = Launcher::new(KTRL).exit_with(std::process::id());
        ktrlr_client::connect(&client_paths, Some(&launcher), "start race test", None, None).map(|(mut conn, connected)| {
            let pid = conn.call("daemon.status", json!({})).unwrap()["pid"].as_u64().unwrap();
            (connected.started, pid)
        })
    });

    let deadline = Instant::now() + Duration::from_secs(60);
    while !std::fs::read_to_string(paths.log()).is_ok_and(|log| log.contains("daemon.lock")) {
        assert!(Instant::now() < deadline, "the spawned daemon never reported the held lock");
        assert!(!client.is_finished(), "the client gave up while the lock was held: {:?}", client.join().unwrap().err());
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(held);

    let (started, pid) = client.join().unwrap().expect("the client connects once the lock is free");
    assert!(started, "the client started the daemon that answers");
    assert_ne!(pid, u64::from(std::process::id()));
    assert!(ktrlr_client::stop(&paths, "start race test").unwrap());
}
