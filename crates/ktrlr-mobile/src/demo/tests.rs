//! The demo daemon on the wire: every op of its table, with the params the client sends.

use super::link::DemoLinks;
use super::op_names;
use super::world::rfc3339;
use crate::hub::{Hub, HubListener, HubOptions, LinkState, answer_call};
use crate::lifecycle::{SessionAction, action_call};
use crate::model::{Snapshot, parse_rfc3339_ms};
use crate::needs_you::Answer;
use crate::rpc::{Notices, RpcClient};
use crate::terminal::{TermPalette, TerminalListener};
use crate::transport::LinkFactory;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;

struct Caller {
    client: RpcClient,
    called: BTreeSet<String>,
}

impl Caller {
    async fn new(links: &DemoLinks) -> (Caller, Notices) {
        let (client, notices) = RpcClient::over(links.open().await.unwrap());
        (Caller { client, called: BTreeSet::new() }, notices)
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.called.insert(method.to_owned());
        self.client.call(method, params).await
    }

    async fn ok(&mut self, method: &str, params: Value) -> Value {
        self.call(method, params).await.unwrap_or_else(|error| panic!("{method}: {}", error.message))
    }

    async fn refused(&mut self, method: &str, params: Value) -> ErrorKind {
        self.call(method, params).await.expect_err(method).kind()
    }
}

fn id_of(rows: &Value, name: &str) -> String {
    rows["sessions"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap()["id"].as_str().unwrap().to_owned()
}

#[tokio::test(start_paused = true)]
async fn every_op_of_the_table_answers_the_params_the_client_builds() {
    let links = DemoLinks::new();
    let (mut demo, _notices) = Caller::new(&links).await;

    demo.client.hello().await.unwrap();
    demo.client.subscribe(vec![Topic::Sessions, Topic::Machines, Topic::Notifications, Topic::Workspaces, Topic::Inbox]).await.unwrap();
    demo.called.extend(["hello".to_owned(), "events.subscribe".to_owned()]);

    let sessions = demo.ok("session.list", json!({})).await;
    for method in ["machine.list", "workspace.list", "ask.list"] {
        demo.ok(method, json!({})).await;
    }
    let feeds = demo.ok("inbox.list", json!({})).await["inboxes"].as_array().unwrap().clone();
    let mut kinds = BTreeSet::new();
    for feed in &feeds {
        let listed = demo.ok("inbox_item.list", json!({"inbox": feed["id"], "limit": 50, "archived": false})).await;
        for card in listed["items"].as_array().unwrap() {
            let kind = card["kind"].as_str().unwrap().to_owned();
            let named = json!({"item": card["id"]});
            assert_eq!(demo.ok("inbox_item.show", named.clone()).await["title"], card["title"]);
            match kind.as_str() {
                "image" => assert!(demo.ok("inbox_item.image", named).await["base64"].as_str().unwrap().starts_with("iVBOR")),
                "pr" => assert!(!demo.ok("inbox_item.pr", named).await["checks"].as_array().unwrap().is_empty()),
                "chart" => assert!(crate::chart::chart_plot(card["data"].to_string(), 340.0, true, crate::chart::ChartType { font: 11.0, digit: 7.0 }, 0).is_some()),
                _ => {}
            }
            demo.ok("inbox_item.archive", json!({"item": card["id"], "archived": false})).await;
            demo.ok("inbox_item.mark", json!({"item": card["id"], "read": true})).await;
            kinds.insert(kind);
        }
        assert_eq!(demo.ok("inbox.update", json!({"inbox": feed["id"], "notify": "muted"})).await["unread"], 0);
    }
    assert_eq!(kinds, ["chart", "image", "issue", "note", "pr", "question", "release"].map(str::to_owned).into(), "the store's demo shows one card of each kind");
    demo.ok("notification.list", json!({"unread": true, "kind": "mod"})).await;
    demo.ok("notification.read", json!({"machine": "local", "session": "s-none"})).await;
    assert_eq!(demo.ok("push.list", json!({"machine": "local"})).await["relay"], "");
    let phone = json!({"machine": "local", "device": "d1", "name": "Phone", "handle": "h", "relay": "r", "key": "k", "show_question": false});
    assert_eq!(demo.refused("push.register", phone).await, ErrorKind::Unsupported);
    assert_eq!(demo.ok("push.unregister", json!({"machine": "local", "device": "d1"})).await["removed"], false);
    let terminals = demo.ok("terminal.list", json!({})).await;
    let loose = terminals["terminals"][0]["address"].clone();
    demo.ok("terminal.keys", json!({"terminal": loose, "keys": ["1"]})).await;
    let read = demo.ok("terminal.read", json!({"terminal": loose, "lines": 0})).await;
    assert_eq!(read["text"], "demo@demo-mac ~/code/recipes % 1");
    demo.ok("terminal.send", json!({"terminal": loose, "text": "2", "force": true})).await;
    assert_eq!(demo.refused("terminal.read", json!({"terminal": "t999"})).await, ErrorKind::NotFound);
    demo.ok("daemon.paths", json!({"machine": "demo-box"})).await;
    for method in ["repo.list", "agent.check"] {
        demo.ok(method, json!({"machine": "local"})).await;
    }
    demo.ok("rules.resolve", json!({"machine": "local", "remote": "git@example.com:acme/recipes.git"})).await;
    assert_eq!(demo.ok("share.list", json!({"machine": "local"})).await["shares"], json!([]));

    let blocked = id_of(&sessions, "import-from-url");
    let chat = json!({"session": blocked, "agent": "claude"});
    let shown = demo.ok("conversation.show", chat.clone()).await;
    let request = shown["items"].as_array().unwrap().iter().find_map(|item| item["tool"]["request"].as_str()).unwrap().to_owned();
    assert_eq!(demo.refused("conversation.send", json!({"session": blocked, "agent": "claude", "text": "hi"})).await, ErrorKind::Conflict);
    let (method, params) = answer_call(&Answer::Permission { session: blocked.clone(), agent: "claude".into(), request, allow: false }).unwrap();
    demo.ok(method, params.clone()).await;
    assert_eq!(demo.refused(method, params).await, ErrorKind::NotFound, "it was answered");

    let asked = demo.ok("ask.list", json!({})).await["asks"][0]["id"].as_str().unwrap().to_owned();
    let (method, params) = answer_call(&Answer::Ask { id: asked, options: vec!["Family".into()], note: Some("Not red.".into()) }).unwrap();
    assert_eq!(demo.ok(method, params).await["note"], "Not red.");
    let outlived = demo.ok("ask.list", json!({})).await["asks"][0].clone();
    assert_eq!(outlived["session_name"], "old-photos");
    let (method, params) = answer_call(&Answer::AskReply { id: outlived["id"].as_str().unwrap().into(), text: "Later.".into() }).unwrap();
    assert_eq!(demo.ok(method, params.clone()).await["status"], "replied");
    assert_eq!(demo.refused(method, params).await, ErrorKind::NotFound);

    demo.ok("conversation.send", json!({"session": blocked, "agent": "claude", "text": "hi"})).await;
    demo.ok("conversation.interrupt", chat.clone()).await;
    demo.ok("conversation.model", json!({"session": blocked, "agent": "claude", "model": "sonnet", "effort": "high"})).await;
    let moded = demo.ok("conversation.mode", json!({"session": blocked, "agent": "claude", "mode": "plan"})).await;
    assert_eq!((moded["model"].as_str(), moded["effort"].as_str(), moded["mode"].as_str()), (Some("sonnet"), Some("high"), Some("plan")));
    demo.ok("conversation.past", json!({"machine": "local", "query": "", "limit": 50, "remote": "git@example.com:acme/recipes.git"})).await;
    demo.ok("conversation.history", json!({"session": blocked, "agent": "claude", "query": "", "limit": 50})).await;
    let attach = json!({"session": blocked, "agent": "claude", "name": "a.txt", "data": "aGk="});
    assert_eq!(demo.refused("conversation.attach", attach).await, ErrorKind::Unsupported);
    let switch = json!({"session": blocked, "agent": "claude", "view": "terminal", "send": "/login"});
    assert_eq!(demo.refused("conversation.switch", switch).await, ErrorKind::Unsupported);

    let stopped = id_of(&sessions, "search-ranking");
    let held = demo.ok("conversation.show", json!({"session": stopped, "agent": "claude"})).await;
    let unsent = held["items"].as_array().unwrap().iter().find(|item| item["not_sent"].is_object()).unwrap()["id"].clone();
    let dismiss = json!({"session": stopped, "agent": "claude", "item": unsent});
    demo.ok("conversation.dismiss", dismiss.clone()).await;
    assert_eq!(demo.refused("conversation.dismiss", dismiss).await, ErrorKind::NotFound);

    let created = demo.ok("session.create", json!({"name": "shopping-list", "machine": "demo-box", "remote": "git@example.com:acme/recipes.git", "prompt": "hi"})).await;
    demo.ok("run.show", json!({"run": created["run_id"]})).await;
    demo.ok("run.logs", json!({"run": created["run_id"]})).await;
    let id = created["id"].as_str().unwrap().to_owned();
    let opened = demo.ok("session.open", json!({"session": id, "terminal": "agent", "agent": "claude"})).await;
    assert_eq!(opened["agent"], "claude-2");
    assert!(demo.ok("session.open", json!({"session": id, "terminal": "shell"})).await["terminal"].as_str().unwrap().starts_with("demo-box/t"));
    demo.ok("conversation.close", json!({"session": id, "agent": "claude-2"})).await;
    for action in [SessionAction::Stop, SessionAction::Start, SessionAction::Rename] {
        let (method, params) = action_call(action, &id, "shopping");
        demo.ok(method, params).await;
    }
    let (method, params) = action_call(SessionAction::Rename, &id, "image-pipeline");
    assert_eq!(demo.refused(method, params).await, ErrorKind::Conflict, "the name is taken on that machine");
    demo.ok("session.risk", json!({"session": id})).await;
    let (method, params) = action_call(SessionAction::Recycle, &id, "");
    demo.ok(method, params.clone()).await;
    assert_eq!(demo.refused(method, params).await, ErrorKind::NotFound);

    assert_eq!(demo.called, op_names().into_iter().map(str::to_owned).collect(), "a new op in the table needs a call here");
    assert_eq!(demo.client.call("session.teleport", json!({})).await.unwrap_err().kind(), ErrorKind::UnknownMethod);
}

#[tokio::test(start_paused = true)]
async fn a_read_marks_the_rows_of_its_target_once() {
    let links = DemoLinks::new();
    let (mut demo, _notices) = Caller::new(&links).await;
    let sessions = demo.ok("session.list", json!({})).await;
    let session = id_of(&sessions, "import-from-url");
    links.state().upgrade().unwrap().world().notify_done(&session);

    let target = json!({"machine": "local", "session": session.rsplit('/').next()});
    assert_eq!(demo.ok("notification.read", target.clone()).await["changed"], 1);
    assert_eq!(demo.ok("notification.read", target).await["changed"], 0);
    assert_eq!(demo.ok("notification.list", json!({"unread": true})).await["notifications"], json!([]));
}

#[tokio::test(start_paused = true)]
async fn dropping_the_links_ends_the_tasks_that_hold_the_state() {
    let links = DemoLinks::new();
    let (demo, _notices) = Caller::new(&links).await;
    demo.client.hello().await.unwrap();
    drop(links);
    demo.client.closed().await;
}

struct Silent;

impl HubListener for Silent {
    fn on_link(&self, _: LinkState) {}

    fn on_snapshot(&self, _: Snapshot) {}

    fn on_unread(&self) {}
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_hub_leaves_nothing_of_the_demo_behind() {
    let links = DemoLinks::new();
    let (state, cores) = (links.state(), links.cores());
    let options = HubOptions { read_names: true, ..HubOptions::default() };
    let hub = Hub::new_with(Arc::new(links), Some(Arc::new(cores)), Arc::new(Silent), None, options);
    hub.start().await;
    while hub.snapshot().loose_terminals.is_empty() {
        tokio::task::yield_now().await;
    }
    let address = hub.snapshot().loose_terminals[0].address.clone();
    let terminal = hub.open_terminal(address, 40, 20, palette(), Arc::new(Silent)).await.unwrap();

    drop(hub);
    while state.upgrade().is_some() {
        tokio::task::yield_now().await;
    }
    drop(terminal);
}

impl TerminalListener for Silent {
    fn on_dirty(&self) {}

    fn on_closed(&self, _: String) {}
}

fn palette() -> TermPalette {
    TermPalette { fg: 0xffffff, bg: 0, cursor: 0xffffff, selection: 0x444444, ansi: vec![0x888888; 16] }
}

#[test]
fn a_time_it_writes_is_the_time_the_client_reads() {
    for ms in [0, 951_827_696_789, 1_798_675_199_999, 4_107_542_400_000] {
        assert_eq!(parse_rfc3339_ms(&rfc3339(ms)), Some(ms), "{}", rfc3339(ms));
    }
}
