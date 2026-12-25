//! The hub's push calls against the repo's `ktrl` (build it first: `mise run cargo build -p ktrl`) over the in-process ssh server,
//! with a scratch home and a scratch core session.

mod support;

use ktrlr_mobile::hub::{Hub, HubListener, HubOptions, LinkState};
use ktrlr_mobile::model::Snapshot;
use ktrlr_mobile::push::{PushPhone, PushTarget};
use ktrlr_mobile::signer::{KeySigner, SoftwareSigner, public_key};
use ktrlr_mobile::ssh::{ConnectOutcome, REMOTE_DAEMON_COMMAND, SshLinks, SshTarget};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use support::ktrl_process::KtrlProcess;
use support::scratch_core::{StopScratchCore, pinned_hc};
use support::ssh_server::{self, Exec, ExecResult, Spec};

const HOST_SEED: u8 = 11;
const SESSION: &str = "ktrlr-poke-test-push";
/// Nothing listens there, so a note the daemon tried to send would leave this machine's network alone.
const RELAY: &str = "http://127.0.0.1:9/push";

struct Backend(KtrlProcess);

impl Exec for Backend {
    fn exec(&self, command: &str) -> ExecResult {
        match command {
            REMOTE_DAEMON_COMMAND => self.0.run(&["daemon", "stdio"]),
            other => ExecResult::Exit { code: 127, stderr: format!("not served: {other}\n") },
        }
    }
}

struct ScratchHome(PathBuf);

impl Drop for ScratchHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Silent;

impl HubListener for Silent {
    fn on_link(&self, _: LinkState) {}

    fn on_snapshot(&self, _: Snapshot) {}

    fn on_unread(&self) {}
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_registers_is_listed_leaves_and_marks_a_target_read() {
    let ktrl = std::env::var_os("KTRLR_TEST_KTRL").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/ktrl"));
    assert!(ktrl.exists(), "no ktrl at {}: run `mise run cargo build -p ktrl`, or set KTRLR_TEST_KTRL", ktrl.display());
    let _core = StopScratchCore(SESSION);
    // Short, because the daemon's socket path lives under it.
    let home = ScratchHome(PathBuf::from(format!("/var/tmp/ktrlr-push-{}", std::process::id())));
    std::fs::create_dir_all(&home.0).unwrap();
    std::fs::write(home.0.join("daemon.json"), format!(r#"{{"push": {{"relay": "{RELAY}"}}}}"#)).unwrap();
    let env = vec![
        ("KTRLR_APP_HOME", home.0.clone().into_os_string()),
        ("KTRLR_HC_SESSION", SESSION.into()),
        ("KTRLR_HC", pinned_hc().into_os_string()),
        ("KTRLR_DAEMON_EXIT_WITH", std::process::id().to_string().into()),
    ];
    let cli = |args: &[&str]| {
        let out = Command::new(&ktrl).args(args).envs(env.iter().cloned()).env_remove("KTRLR_TOKEN").env_remove("KTRLR_SESSION").env_remove("KTRLR_SOCKET").output().unwrap();
        assert!(out.status.success(), "ktrl {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };

    let process = KtrlProcess { ktrl: ktrl.clone().into_os_string(), env: env.clone(), ended: Default::default() };
    let (signer, _) = SoftwareSigner::generate();
    let signer = Arc::new(signer);
    let spec = Spec { host_key: ssh_server::host_key(HOST_SEED), authorized: vec![public_key(&*signer, "push test").unwrap()], authorized_file: None, kex: None, exec: Arc::new(Backend(process)) };
    let server = ssh_server::start(spec, "127.0.0.1:0").await;
    let target =
        SshTarget { host: "127.0.0.1".into(), port: server.addr.port(), user: "can".into(), pinned: Some(ssh_server::openssh(&ssh_server::host_key(HOST_SEED))), key_comment: "push test".into() };
    let hub = Hub::over_ssh_with(Arc::new(SshLinks::new(target, signer as Arc<dyn KeySigner>)), Arc::new(Silent), None, HubOptions::default());
    assert!(matches!(hub.connect().await, ConnectOutcome::Connected { .. }));
    // `connect` answers before the link's task holds its client, and `refresh` fails until it does.
    while hub.refresh().await.is_err() {
        tokio::task::yield_now().await;
    }

    assert_eq!(hub.push_list().await.unwrap().relay, RELAY);
    hub.push_register("d1".into(), "Test phone".into(), "handle".into(), RELAY.into(), vec![7; 32], true).await.unwrap();
    assert_eq!(hub.push_list().await.unwrap().phones, [PushPhone { device: "d1".into(), name: "Test phone".into(), show_question: true, stale: false }]);
    hub.push_unregister("d1".into()).await.unwrap();
    hub.push_unregister("d1".into()).await.unwrap();
    assert_eq!(hub.push_list().await.unwrap().phones, []);

    let raise = |session: &str| cli(&["notification", "raise", "--title", "Fix login", "--level", "needs", "--session", session]);
    raise("s-seen");
    raise("s-other");
    let raised = hub.unread_needs().await.unwrap();
    assert_eq!((raised.ids.len(), raised.without_item), (2, 2));
    let seen = raised.ids.iter().copied().min();
    hub.mark_seen(PushTarget { machine: "local".into(), session: Some("s-seen".into()), notification: seen, ..PushTarget::default() }).await.unwrap();
    assert_eq!(hub.unread_needs().await.unwrap().ids, raised.ids.iter().copied().filter(|id| Some(*id) != seen).collect::<Vec<_>>());
    let unread = cli(&["notification", "list", "--unread"]);
    let sessions: Vec<&str> = unread["notifications"].as_array().unwrap().iter().filter_map(|row| row["target"]["session"].as_str().or(row["session"].as_str())).collect();
    assert_eq!(sessions.len(), 1, "{unread}");
    assert!(sessions[0].ends_with("s-other"), "{unread}");

    let _ = cli(&["daemon", "stop"]);
}
