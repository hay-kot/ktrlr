//! The daemon's life as a client sees it, on every OS ktrl runs on: a client
//! starts the real daemon when none answers, the daemon serves its socket, and
//! a stop leaves the socket and `daemon.lock` free. The other tests fake `hc`
//! and `gh` with shell scripts, so they run on Unix only.

use ktrlr_client::Launcher;
use ktrlr_proto::Paths;
use serde_json::json;

const KTRL: &str = env!("CARGO_BIN_EXE_ktrl");

#[test]
fn a_client_starts_the_daemon_and_a_stop_frees_its_socket_and_lock() {
    // Short: the socket path must fit sun_path, and macOS's own temp folder is long.
    let tmp = if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() };
    let dir = tempfile::Builder::new().prefix("kl").tempdir_in(tmp).unwrap();
    // As the daemon resolves them from the client's KTRLR_* variables: the run folder sits in its own data home.
    let root = dir.path();
    let paths = Paths { config_home: root.join("config"), data_home: root.join("data"), run_dir: root.join("data/run"), socket: root.join("data/run/daemon.sock") };
    // SAFETY: the only test in this binary; the daemon it starts inherits these. An `hc` that does not exist keeps it
    // off the real core and its machines.
    unsafe {
        std::env::set_var("KTRLR_HC", dir.path().join("no-hc"));
        std::env::set_var("KTRLR_HC_SESSION", "ktrl-lifecycle-test");
    }
    let launcher = Launcher::new(KTRL).exit_with(std::process::id());

    let (mut client, connected) = ktrlr_client::connect(&paths, Some(&launcher), "lifecycle test", None, None).unwrap();
    assert!(connected.started, "no daemon ran, so this client starts one");
    assert_eq!(connected.version, ktrlr_client::VERSION);
    let status = client.call("daemon.status", json!({})).unwrap();
    let pid = status["pid"].as_u64().unwrap();
    assert_ne!(pid, u64::from(std::process::id()), "the daemon is a process of its own");
    assert!(client.call("no.such.op", json!({})).is_err());
    drop(client);

    let (_again, connected) = ktrlr_client::connect(&paths, Some(&launcher), "lifecycle test", None, None).unwrap();
    assert!(!connected.started, "the running daemon answers the next client");
    drop(_again);

    assert!(ktrlr_client::stop(&paths, "lifecycle test").unwrap());
    assert!(ktrlr_client::connect_existing(&paths, "lifecycle test").is_err(), "nothing answers after the stop");
    let lock = std::fs::OpenOptions::new().write(true).open(paths.run_dir.join("daemon.lock")).unwrap();
    assert!(lock.try_lock().is_ok(), "the stopped daemon let go of daemon.lock");
    assert!(!ktrlr_client::stop(&paths, "lifecycle test").unwrap(), "a second stop finds no daemon");

    // The daemon's stderr is daemon.log: a failed op is there with what ties it to this client, in plain text.
    let log = std::fs::read_to_string(paths.log()).unwrap();
    let line = log.lines().find(|l| l.contains("op failed")).unwrap_or_else(|| panic!("no failed op in daemon.log:\n{log}"));
    for part in ["op=\"no.such.op\"", "client=\"lifecycle test\"", "kind=\"unknown_method\""] {
        assert!(line.contains(part), "{part} missing from {line}");
    }
    assert!(!log.contains('\u{1b}'), "colour codes in daemon.log:\n{log}");
}
