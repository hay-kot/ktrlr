//! An open conversation over a scripted daemon on in-memory pipes: the first read, live items, a message sent, the turn stopped,
//! and the reads again after a drop or a lost-events notice. Each test waits on what the listener hears or the daemon is sent.

use ktrlr_mobile::chat::{ChatRole, ChatStatus, ChatView, ToolState};
use ktrlr_mobile::conversation::{Conversation, ConversationListener, SendOutcome};
use ktrlr_mobile::hub::{Hub, HubListener, HubOptions, LinkState};
use ktrlr_mobile::model::{HubError, Snapshot};
use ktrlr_mobile::needs_you::Answer;
use ktrlr_mobile::transport::{DuplexTransport, LinkFactory};
use ktrlr_proto::{ErrorKind, notification, reply};
use serde_json::{Value, json};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc;

struct Quiet;

impl HubListener for Quiet {
    fn on_link(&self, _: LinkState) {}
    fn on_snapshot(&self, _: Snapshot) {}
    fn on_unread(&self) {}
}

struct Links(tokio::sync::Mutex<mpsc::UnboundedReceiver<DuplexTransport>>);

impl LinkFactory for Links {
    fn open(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<ktrlr_mobile::transport::Link>> + Send + '_>> {
        Box::pin(async move {
            let next = self.0.lock().await.recv().await.expect("the test ended");
            ktrlr_mobile::transport::Transport::open(next).await
        })
    }
}

struct Chat(Mutex<mpsc::UnboundedSender<ChatView>>);

impl ConversationListener for Chat {
    fn on_chat(&self, view: ChatView) {
        let _ = self.0.lock().unwrap().send(view);
    }
}

struct Views(mpsc::UnboundedReceiver<ChatView>);

impl Views {
    async fn until(&mut self, wanted: impl Fn(&ChatView) -> bool) -> ChatView {
        loop {
            let view = self.0.recv().await.expect("the conversation is gone");
            if wanted(&view) {
                return view;
            }
        }
    }
}

struct Daemon {
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: WriteHalf<DuplexStream>,
    /// What `share.list` answers. Each read of a conversation asks it beside `conversation.show`, and `request` answers it on its own.
    shares: Value,
}

impl Daemon {
    async fn request(&mut self) -> Value {
        loop {
            let mut line = String::new();
            assert!(self.reader.read_line(&mut line).await.unwrap() > 0, "the hub closed the link");
            let request: Value = serde_json::from_str(&line).unwrap();
            if request["method"] != "share.list" {
                return request;
            }
            let shares = self.shares.clone();
            self.answer(&request, shares).await;
        }
    }

    async fn send(&mut self, message: Value) {
        let mut line = serde_json::to_vec(&message).unwrap();
        line.push(b'\n');
        self.writer.write_all(&line).await.unwrap();
    }

    async fn event(&mut self, kind: &str, data: Value) {
        self.send(notification("event", json!({"seq": 1, "machine": "local", "type": kind, "data": data}))).await;
    }

    async fn answer(&mut self, request: &Value, result: Value) {
        self.send(reply(request["id"].clone(), Ok(result))).await;
    }

    async fn hello(&mut self) {
        let hello = self.request().await;
        self.answer(&hello, json!({"generation": ktrlr_proto::GENERATION, "version": "9.9.9", "methods": [], "features": []})).await;
    }

    /// The first snapshot's seven reads: a working session raises no more.
    async fn reads(&mut self) {
        for _ in 0..7 {
            let request = self.request().await;
            let result = match request["method"].as_str().unwrap() {
                "session.list" => {
                    json!({"sessions": [{"id": "local/s-1", "name": "api work", "machine": "local", "kind": "code", "state": "active", "status": "working", "terminals": []}], "machines": [{"name": "local", "state": "connected"}]})
                }
                "machine.list" => json!({"machines": [{"name": "local", "link": "connected"}]}),
                "terminal.list" => json!({"terminals": []}),
                "workspace.list" => json!({"workspaces": []}),
                "ask.list" => json!({"asks": []}),
                "notification.list" => json!({"notifications": []}),
                "inbox.list" => json!({"inboxes": [], "folders": [], "machines": []}),
                other => panic!("unexpected call {other}"),
            };
            self.answer(&request, result).await;
        }
    }
}

struct Rig {
    hub: Arc<Hub>,
    links: mpsc::UnboundedSender<DuplexTransport>,
    calls: Daemon,
    events: Daemon,
}

fn connection(links: &mpsc::UnboundedSender<DuplexTransport>) -> Daemon {
    let (transport, daemon) = DuplexTransport::pair();
    links.send(transport).unwrap();
    let (read, writer) = tokio::io::split(daemon);
    Daemon { reader: BufReader::new(read), writer, shares: json!({"shares": []}) }
}

impl Rig {
    /// A connected hub with its first snapshot read.
    async fn new() -> Rig {
        let (links, rx) = mpsc::unbounded_channel();
        let options = HubOptions { backoff_initial: Duration::ZERO, backoff_max: Duration::ZERO, ..HubOptions::default() };
        let hub = Hub::new_with(Arc::new(Links(tokio::sync::Mutex::new(rx))), None, Arc::new(Quiet), None, options);
        let (calls, events) = (connection(&links), connection(&links));
        let mut rig = Rig { hub, links, calls, events };
        rig.hub.start().await;
        rig.handshake().await;
        rig
    }

    async fn handshake(&mut self) {
        let Rig { calls, events, .. } = self;
        tokio::join!(
            async {
                calls.hello().await;
                calls.reads().await;
            },
            async {
                events.hello().await;
                let subscribe = events.request().await;
                events.answer(&subscribe, json!({"seq": 1, "snapshot": {"machine": "local"}})).await;
            }
        );
        while !matches!(self.hub.link(), LinkState::Connected { .. }) {
            tokio::task::yield_now().await;
        }
    }

    /// Opens the conversation of agent claude of local/s-1 and answers its read with `view`.
    async fn open(&mut self, view: Value) -> (Arc<Conversation>, Views) {
        self.open_agent("claude", view).await
    }

    async fn open_agent(&mut self, agent: &str, view: Value) -> (Arc<Conversation>, Views) {
        let (tx, rx) = mpsc::unbounded_channel();
        let hub = self.hub.clone();
        let name = agent.to_owned();
        let opening = tokio::spawn(async move { hub.open_conversation("local/s-1".into(), name, Arc::new(Chat(Mutex::new(tx)))).await });
        // The read asks share.list beside conversation.show, in either order: answer both, so the first view has the shares.
        let (mut listed, mut shown) = (false, false);
        while !(listed && shown) {
            let mut line = String::new();
            self.calls.reader.read_line(&mut line).await.unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            if request["method"] == "share.list" {
                let shares = self.calls.shares.clone();
                self.calls.answer(&request, shares).await;
                listed = true;
            } else {
                assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("conversation.show"), json!({"session": "local/s-1", "agent": agent})));
                self.calls.answer(&request, view.clone()).await;
                shown = true;
            }
        }
        (opening.await.unwrap().unwrap(), Views(rx))
    }
}

fn user(id: &str, text: &str) -> Value {
    json!({"id": id, "kind": "user", "text": text, "started_at": 1_000})
}

fn assistant(id: &str, text: &str, streaming: bool) -> Value {
    let mut item = json!({"id": id, "kind": "assistant", "text": text});
    if streaming {
        item["streaming"] = json!(true);
    }
    item
}

fn show(items: Vec<Value>, status: &str) -> Value {
    show_of("claude", items, status)
}

/// A read of the conversation of agent `name`, which runs claude's program too.
fn show_of(name: &str, items: Vec<Value>, status: &str) -> Value {
    json!({"session": "s-1", "machine": "local", "agent_name": name, "view": "conversation", "status": status, "agent": "claude", "items": items})
}

/// What a call answers: the view without its items.
fn answer_of(name: &str, status: &str) -> Value {
    json!({"session": "s-1", "machine": "local", "agent_name": name, "view": "conversation", "status": status, "agent": "claude"})
}

fn item_of(name: &str, item: Value) -> Value {
    json!({"session": "s-1", "machine": "local", "agent_name": name, "item": item})
}

fn item_event(item: Value) -> Value {
    json!({"session": "s-1", "machine": "local", "agent_name": "claude", "item": item})
}

#[tokio::test]
async fn it_reads_the_conversation_and_pushes_the_first_view() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(show(vec![user("u1", "add a retry"), assistant("a1", "Done.", false)], "idle")).await;
    let first = views.until(|_| true).await;
    assert_eq!(first.turns().iter().map(|t| (t.role, t.text.as_str())).collect::<Vec<_>>(), [(ChatRole::User, "add a retry"), (ChatRole::Assistant, "Done.")]);
    assert!(first.in_chat_view && first.status == ChatStatus::Idle && first.agent == "claude");
    assert_eq!(conversation.view(), first);
}

#[tokio::test]
async fn a_session_in_the_terminal_view_has_no_chat_and_says_so() {
    let mut rig = Rig::new().await;
    let (_conversation, mut views) = rig.open(json!({"session": "s-1", "machine": "local", "view": "terminal", "status": "stopped", "agent": ""})).await;
    let view = views.until(|_| true).await;
    assert!(!view.in_chat_view && view.turns().is_empty());
}

#[tokio::test]
async fn items_arrive_live_and_a_streaming_answer_grows_in_place() {
    let mut rig = Rig::new().await;
    let (_conversation, mut views) = rig.open(show(vec![user("u1", "hi")], "idle")).await;
    views.until(|_| true).await;

    rig.events.event("conversation.item", item_event(assistant("a1", "Hel", true))).await;
    let view = views.until(|v| v.turns().len() == 2).await;
    assert!(view.turns()[1].streaming);
    rig.events.event("conversation.item", item_event(assistant("a1", "Hello there", false))).await;
    let view = views.until(|v| v.turns()[1].text == "Hello there").await;
    assert_eq!((view.turns().len(), view.turns()[1].streaming), (2, false), "the same id replaced the turn");

    rig.events
        .event(
            "conversation.changed",
            json!({"session": "s-1", "machine": "local", "agent_name": "claude", "view": "conversation", "status": "working", "agent": "claude", "activity": "Running cargo test", "turn_started_at": 5_000}),
        )
        .await;
    let view = views.until(|v| v.status == ChatStatus::Working).await;
    assert_eq!((view.activity.as_deref(), view.turn_started_ms, view.turns().len()), (Some("Running cargo test"), Some(5_000), 2), "a change without items keeps the turns");
}

#[tokio::test]
async fn a_change_that_carries_items_replaces_them_and_other_conversations_are_ignored() {
    let mut rig = Rig::new().await;
    let (_conversation, mut views) = rig.open(show(vec![user("u1", "old")], "idle")).await;
    views.until(|_| true).await;

    rig.events.event("conversation.item", json!({"session": "s-2", "machine": "local", "item": user("x", "another session")})).await;
    rig.events.event("conversation.item", json!({"session": "s-1", "agent_name": "pi-2", "machine": "local", "item": user("y", "an extra agent")})).await;
    let mut replaced = show(vec![user("n1", "new one"), user("n2", "new two")], "idle");
    replaced["session"] = json!("local/s-1");
    rig.events.event("conversation.changed", replaced).await;
    let view = views.until(|_| true).await;
    assert_eq!(view.turns().iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["new one", "new two"], "the first push is the replacement: nothing else changed the turns");
}

#[tokio::test]
async fn an_event_that_arrives_during_the_read_is_applied_after_it() {
    let mut rig = Rig::new().await;
    let (tx, rx) = mpsc::unbounded_channel();
    let hub = rig.hub.clone();
    let opening = tokio::spawn(async move { hub.open_conversation("local/s-1".into(), "claude".into(), Arc::new(Chat(Mutex::new(tx)))).await });
    let show_request = rig.calls.request().await;
    rig.events.event("conversation.item", item_event(assistant("a2", "arrived mid-read", false))).await;
    // The event reaches the hub on its own connection: let the hub hear it before the answer goes out.
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    rig.calls.answer(&show_request, show(vec![user("u1", "hi")], "working")).await;
    let _conversation = opening.await.unwrap().unwrap();
    let mut views = Views(rx);
    let view = views.until(|v| v.turns().len() == 2).await;
    assert_eq!(view.turns()[1].text, "arrived mid-read");
}

#[tokio::test]
async fn send_posts_the_message_and_takes_the_status_from_the_answer() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(show(vec![], "idle")).await;
    views.until(|_| true).await;

    let sending = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.send("run the tests".into(), vec![]).await })
    };
    let request = rig.calls.request().await;
    assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("conversation.send"), json!({"session": "local/s-1", "agent": "claude", "text": "run the tests"})));
    rig.calls.answer(&request, json!({"session": "s-1", "machine": "local", "view": "conversation", "status": "working", "agent": "claude"})).await;
    sending.await.unwrap().unwrap();
    views.until(|v| v.status == ChatStatus::Working).await;

    rig.events.event("conversation.item", item_event(user("u9", "run the tests"))).await;
    let view = views.until(|v| v.turns().len() == 1).await;
    assert_eq!(view.turns()[0].text, "run the tests", "the message shows when the daemon's item arrives");
}

#[tokio::test]
async fn send_names_the_attached_paths_and_may_have_no_text() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(show(vec![], "idle")).await;
    views.until(|_| true).await;
    let sending = tokio::spawn(async move { conversation.send(String::new(), vec!["/m/a/one.png".into(), "/m/a/two.txt".into()]).await });
    let request = rig.calls.request().await;
    assert_eq!(request["params"], json!({"session": "local/s-1", "agent": "claude", "text": "", "attachments": ["/m/a/one.png", "/m/a/two.txt"]}));
    rig.calls.answer(&request, json!({"session": "s-1", "machine": "local", "view": "conversation", "status": "working", "agent": "claude"})).await;
    sending.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_small_file_goes_in_one_attach_call_and_answers_its_path() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(show(vec![], "idle")).await;
    views.until(|_| true).await;
    let attaching = tokio::spawn(async move { conversation.attach("notes.txt".into(), b"foobar".to_vec()).await });
    let request = rig.calls.request().await;
    assert_eq!(request["method"], "conversation.attach");
    assert_eq!(request["params"], json!({"session": "local/s-1", "agent": "claude", "name": "notes.txt", "data": "Zm9vYmFy"}));
    rig.calls.answer(&request, json!({"session": "s-1", "machine": "local", "path": "/m/a/notes.txt", "name": "notes.txt", "size": 6})).await;
    assert_eq!(attaching.await.unwrap().unwrap(), "/m/a/notes.txt");
}

#[tokio::test]
async fn an_empty_file_still_makes_its_one_call() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(show(vec![], "idle")).await;
    views.until(|_| true).await;
    let attaching = tokio::spawn(async move { conversation.attach("empty".into(), vec![]).await });
    let request = rig.calls.request().await;
    assert_eq!(request["params"]["data"], "");
    rig.calls.answer(&request, json!({"session": "s-1", "machine": "local", "path": "/m/a/empty", "name": "empty", "size": 0})).await;
    assert_eq!(attaching.await.unwrap().unwrap(), "/m/a/empty");
}

#[tokio::test]
async fn a_big_file_goes_in_parts_that_append_to_the_first_path() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(show(vec![], "idle")).await;
    views.until(|_| true).await;
    let bytes = vec![7u8; 9 * 1024 * 1024];
    let attaching = tokio::spawn(async move { conversation.attach("big.bin".into(), bytes).await });
    let mut sizes = Vec::new();
    for part in 0..3 {
        let request = rig.calls.request().await;
        let params = &request["params"];
        assert_eq!(params.get("append").and_then(Value::as_str), (part > 0).then_some("/m/a/big.bin"), "part {part}");
        sizes.push(params["data"].as_str().unwrap().len());
        rig.calls.answer(&request, json!({"session": "s-1", "machine": "local", "path": "/m/a/big.bin", "name": "big.bin", "size": 1})).await;
    }
    assert_eq!(attaching.await.unwrap().unwrap(), "/m/a/big.bin");
    assert_eq!(sizes, vec![4 * 1024 * 1024 / 3 * 4 + 4, 4 * 1024 * 1024 / 3 * 4 + 4, 1024 * 1024 / 3 * 4 + 4]);
}

#[tokio::test]
async fn a_daemon_that_ignores_append_is_named_too_old() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(show(vec![], "idle")).await;
    views.until(|_| true).await;
    let attaching = tokio::spawn(async move { conversation.attach("big.bin".into(), vec![1u8; 5 * 1024 * 1024]).await });
    let first = rig.calls.request().await;
    rig.calls.answer(&first, json!({"session": "s-1", "machine": "local", "path": "/m/a/big.bin", "name": "big.bin", "size": 1})).await;
    let second = rig.calls.request().await;
    rig.calls.answer(&second, json!({"session": "s-1", "machine": "local", "path": "/m/a/big-2.bin", "name": "big.bin", "size": 1})).await;
    let HubError::Failed { message, .. } = attaching.await.unwrap().unwrap_err();
    assert!(message.contains("too old"), "{message}");
}

#[tokio::test]
async fn a_file_over_the_limit_is_refused_before_any_call() {
    let mut rig = Rig::new().await;
    let (conversation, _views) = rig.open(show(vec![], "idle")).await;
    let bytes = vec![0u8; ktrlr_mobile::conversation::MAX_ATTACHMENT as usize + 1];
    let HubError::Failed { kind, message } = conversation.attach("huge.bin".into(), bytes).await.unwrap_err();
    assert_eq!(kind, "invalid");
    assert!(message.starts_with("huge.bin is 129 MB"), "{message}");
}

#[tokio::test]
async fn a_refused_send_keeps_the_daemons_kind() {
    let mut rig = Rig::new().await;
    let (conversation, _views) = rig.open(show(vec![], "idle")).await;
    let sending = tokio::spawn(async move { conversation.send("hi".into(), vec![]).await });
    let request = rig.calls.request().await;
    rig.calls.send(reply(request["id"].clone(), Err(ktrlr_proto::RpcError::new(ErrorKind::Conflict, "the session is in the terminal view")))).await;
    let HubError::Failed { kind, message } = sending.await.unwrap().unwrap_err();
    assert_eq!((kind.as_str(), message.as_str()), ("conflict", "the session is in the terminal view"));
}

fn refused(request: &Value, kind: ErrorKind, detail: Value) -> Value {
    reply(request["id"].clone(), Err(ktrlr_proto::RpcError::new(kind, "the message was not sent").detail(detail)))
}

#[tokio::test]
async fn a_send_that_fails_in_time_leaves_the_words_to_the_chat() {
    let mut rig = Rig::new().await;
    let (conversation, _views) = rig.open(show(vec![], "idle")).await;
    let sending = tokio::spawn(async move { conversation.send("hi".into(), vec![]).await });
    let request = rig.calls.request().await;
    rig.calls.send(refused(&request, ErrorKind::Unavailable, json!({"not_sent": "u9"}))).await;
    assert_eq!(sending.await.unwrap().unwrap(), SendOutcome::Held);
}

#[tokio::test]
async fn a_send_without_an_answer_says_whether_the_chat_shows_the_message() {
    for shown in [false, true] {
        let mut rig = Rig::new().await;
        let (conversation, mut views) = rig.open(show(vec![user("u1", "hi")], "idle")).await;
        views.until(|_| true).await;
        let sending = tokio::spawn(async move { conversation.send("hi ".into(), vec![]).await });
        let request = rig.calls.request().await;
        if shown {
            rig.events.event("conversation.item", item_event(user("u2", "hi"))).await;
            views.until(|v| v.turns().len() == 2).await;
        } else {
            rig.events.event("conversation.item", item_event(user("u2", "hi there"))).await;
            views.until(|v| v.turns().len() == 2).await;
        }
        rig.calls.send(refused(&request, ErrorKind::Unavailable, json!({"may_have_applied": true}))).await;
        assert_eq!(sending.await.unwrap().unwrap(), SendOutcome::Unanswered { shown });
    }
}

fn held_message() -> Value {
    json!({"id": "u9", "kind": "user", "text": "Add limits",
        "not_sent": {"reason": "The agent stopped reading messages.", "hint": "A new message starts it again.", "text": "Add limits please", "attachments": ["/srv/a.png"]}})
}

#[tokio::test]
async fn send_again_replaces_the_message_with_its_own_words_and_files() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(show(vec![held_message()], "stopped")).await;
    let view = views.until(|_| true).await;
    let not_sent = view.turns()[0].not_sent.clone().unwrap();
    assert_eq!((not_sent.reason.as_str(), not_sent.hint.as_deref()), ("The agent stopped reading messages.", Some("A new message starts it again.")));

    let again = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.send_again("u9".into()).await })
    };
    let request = rig.calls.request().await;
    assert_eq!(request["method"], "conversation.send");
    assert_eq!(request["params"], json!({"session": "local/s-1", "agent": "claude", "text": "Add limits please", "attachments": ["/srv/a.png"], "replaces": "u9"}));
    rig.calls.send(refused(&request, ErrorKind::NotFound, Value::Null)).await;
    assert_eq!(again.await.unwrap().unwrap(), SendOutcome::Held, "it is on its way already");

    assert_eq!(conversation.send_again("u1".into()).await.unwrap(), SendOutcome::Held, "a message that is not there makes no call");
}

#[tokio::test]
async fn dismiss_names_the_message_and_takes_one_that_is_gone_as_done() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(show(vec![held_message()], "idle")).await;
    views.until(|_| true).await;
    for (kind, done) in [(ErrorKind::NotFound, true), (ErrorKind::Unavailable, false)] {
        let conversation = conversation.clone();
        let dismissing = tokio::spawn(async move { conversation.dismiss("u9".into()).await });
        let request = rig.calls.request().await;
        assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("conversation.dismiss"), json!({"session": "local/s-1", "agent": "claude", "item": "u9"})));
        rig.calls.send(refused(&request, kind, Value::Null)).await;
        assert_eq!(dismissing.await.unwrap().is_ok(), done, "{kind:?}");
    }
}

#[tokio::test]
async fn stop_interrupts_the_turn() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(show(vec![], "working")).await;
    views.until(|v| v.status == ChatStatus::Working).await;
    let stopping = tokio::spawn(async move { conversation.stop().await });
    let request = rig.calls.request().await;
    assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("conversation.interrupt"), json!({"session": "local/s-1", "agent": "claude"})));
    rig.calls.answer(&request, json!({"session": "s-1", "machine": "local", "view": "conversation", "status": "idle", "agent": "claude"})).await;
    stopping.await.unwrap().unwrap();
    views.until(|v| v.status == ChatStatus::Idle).await;
}

#[tokio::test]
async fn a_tool_that_asks_is_docked_and_a_tap_goes_to_conversation_answer() {
    let mut rig = Rig::new().await;
    let asking = json!({"id": "t1", "kind": "tool", "text": "", "tool": {"name": "Bash", "kind": "shell", "input": {"command": "rm -rf build"}, "status": "asking", "request": "r7"}});
    let (_conversation, mut views) = rig.open(show(vec![user("u1", "clean up"), asking], "blocked")).await;
    let view = views.until(|_| true).await;
    let ask = view.ask.clone().expect("the request is docked");
    assert_eq!((ask.request.as_str(), ask.question.as_str(), view.status), ("r7", "Allow Bash: rm -rf build", ChatStatus::Blocked));
    assert_eq!(view.turns()[1].tool.as_ref().unwrap().state, ToolState::Asking);

    let answer = ask.options[0].answer.clone().unwrap();
    assert_eq!(answer, Answer::Permission { session: "local/s-1".into(), agent: "claude".into(), request: "r7".into(), allow: true });
    let hub = rig.hub.clone();
    let answering = tokio::spawn(async move { hub.answer(answer).await });
    let request = rig.calls.request().await;
    assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("conversation.answer"), json!({"session": "local/s-1", "agent": "claude", "request": "r7", "allow": true})));
    rig.calls.answer(&request, json!({})).await;
    answering.await.unwrap().unwrap();

    let mut allowed = json!({"id": "t1", "kind": "tool", "text": "", "tool": {"name": "Bash", "kind": "shell", "input": {"command": "rm -rf build"}, "status": "running", "request": "r7"}});
    rig.events.event("conversation.item", item_event(allowed.take())).await;
    let view = views.until(|v| v.ask.is_none()).await;
    assert_eq!(view.turns()[1].tool.as_ref().unwrap().state, ToolState::Running);
}

#[tokio::test]
async fn earlier_turns_are_held_back_and_show_earlier_widens_the_window() {
    let mut rig = Rig::new().await;
    let items: Vec<Value> = (0..150).map(|n| user(&format!("m{n}"), &format!("turn {n}"))).collect();
    let (conversation, mut views) = rig.open(show(items, "idle")).await;
    let first = views.until(|_| true).await;
    assert_eq!((first.turns().len(), first.earlier, first.turns()[0].text.as_str()), (60, 90, "turn 90"));
    conversation.show_earlier();
    let wider = views.until(|_| true).await;
    assert_eq!((wider.turns().len(), wider.earlier, wider.turns()[0].text.as_str()), (120, 30, "turn 30"));
    conversation.show_earlier();
    let all = views.until(|_| true).await;
    assert_eq!((all.turns().len(), all.earlier), (150, 0));
}

#[tokio::test]
async fn a_new_link_and_a_lost_events_notice_read_the_conversation_again() {
    let mut rig = Rig::new().await;
    let (_conversation, mut views) = rig.open(show(vec![user("u1", "first")], "idle")).await;
    views.until(|_| true).await;

    rig.events.send(notification("missed", json!({"seq": 9, "snapshot": {"machine": "local"}}))).await;
    // The hub reads its lists again, and the open conversation with them.
    let mut shown = false;
    for _ in 0..9 {
        let request = rig.calls.request().await;
        let method = request["method"].as_str().unwrap().to_owned();
        let result = match method.as_str() {
            "conversation.show" => {
                shown = true;
                show(vec![user("u1", "first"), assistant("a1", "while you were away", false)], "idle")
            }
            "session.list" => {
                json!({"sessions": [{"id": "local/s-1", "name": "api work", "machine": "local", "kind": "code", "state": "active", "status": "working", "terminals": []}], "machines": []})
            }
            "machine.list" => json!({"machines": []}),
            "terminal.list" => json!({"terminals": []}),
            "workspace.list" => json!({"workspaces": []}),
            "ask.list" => json!({"asks": []}),
            "notification.list" => json!({"notifications": []}),
            "inbox.list" => json!({"inboxes": [], "folders": [], "machines": []}),
            other => panic!("unexpected {other}"),
        };
        rig.calls.answer(&request, result).await;
        if shown {
            break;
        }
    }
    let view = views.until(|v| v.turns().len() == 2).await;
    assert_eq!(view.turns()[1].text, "while you were away");

    drop(std::mem::replace(&mut rig.calls, connection(&rig.links)));
    drop(std::mem::replace(&mut rig.events, connection(&rig.links)));
    // The old connections are gone and the new pair is what the hub reconnects through.
    rig.handshake().await;
    let again = rig.calls.request().await;
    assert_eq!(again["method"], "conversation.show", "a new link reads the open conversation again");
    rig.calls.answer(&again, show(vec![user("u1", "first"), assistant("a1", "while you were away", false), assistant("a2", "after the drop", false)], "idle")).await;
    views.until(|v| v.turns().len() == 3).await;
}

#[tokio::test]
async fn a_closed_conversation_hears_nothing_more_and_an_offline_hub_sends_nothing() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(show(vec![], "idle")).await;
    views.until(|_| true).await;
    conversation.close();
    rig.events.event("conversation.item", item_event(user("u2", "ignored"))).await;
    rig.events.event("session.updated", json!({"id": "local/s-1", "name": "api work", "machine": "local", "kind": "code", "state": "active", "status": "idle", "terminals": []})).await;
    // The snapshot event is one the hub handles after the conversation event: once it has, the first was routed.
    while rig.hub.snapshot().sessions[0].status.as_deref() != Some("idle") {
        tokio::task::yield_now().await;
    }
    assert!(views.0.try_recv().is_err(), "a closed conversation pushes nothing");

    let hub = rig.hub.clone();
    hub.stop().await;
    let HubError::Failed { kind, .. } = conversation.send("hi".into(), vec![]).await.unwrap_err();
    assert_eq!(kind, "unavailable");
}

fn pickers() -> Value {
    json!({"session": "s-1", "machine": "local", "agent_name": "claude", "view": "conversation", "status": "idle", "agent": "claude", "model": "opus", "effort": "low", "mode": "default",
        "models": [{"value": "opus", "label": "Opus 5.5", "efforts": ["low", "high"]}, {"value": "haiku", "label": "Haiku 4"}], "modes": ["default", "plan"], "items": []})
}

#[tokio::test]
async fn set_model_and_set_mode_call_the_daemon_and_show_what_it_answers() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(pickers()).await;
    let first = views.until(|_| true).await;
    assert_eq!((first.model_label.as_str(), first.mode_label.as_str()), ("Opus 5.5 \u{b7} Low", "Default"));

    let setting = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.set_model(Some("haiku".into()), None).await })
    };
    let request = rig.calls.request().await;
    assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("conversation.model"), json!({"session": "local/s-1", "agent": "claude", "model": "haiku"})));
    let mut answer = pickers();
    answer["model"] = json!("haiku");
    answer.as_object_mut().unwrap().remove("items");
    answer.as_object_mut().unwrap().remove("effort");
    rig.calls.answer(&request, answer).await;
    setting.await.unwrap().unwrap();
    let view = views.until(|v| v.model_label == "Haiku 4").await;
    assert!(view.efforts.is_empty());

    let setting = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.set_model(None, Some("high".into())).await })
    };
    let request = rig.calls.request().await;
    assert_eq!(request["params"], json!({"session": "local/s-1", "agent": "claude", "effort": "high"}));
    rig.calls.answer(&request, json!({"session": "s-1", "machine": "local", "view": "conversation", "status": "idle", "agent": "claude", "effort": "high"})).await;
    setting.await.unwrap().unwrap();

    let setting = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.set_mode("plan".into()).await })
    };
    let request = rig.calls.request().await;
    assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("conversation.mode"), json!({"session": "local/s-1", "agent": "claude", "mode": "plan"})));
    rig.calls.send(reply(request["id"].clone(), Err(ktrlr_proto::RpcError::new(ErrorKind::Conflict, "codex is working")))).await;
    let HubError::Failed { kind, message } = setting.await.unwrap().unwrap_err();
    assert_eq!((kind.as_str(), message.as_str()), ("conflict", "codex is working"));
}

#[tokio::test]
async fn a_conversation_changed_event_moves_the_pickers() {
    let mut rig = Rig::new().await;
    let (_conversation, mut views) = rig.open(pickers()).await;
    views.until(|_| true).await;
    let mut changed = pickers();
    changed.as_object_mut().unwrap().remove("items");
    changed["mode"] = json!("plan");
    rig.events.event("conversation.changed", changed).await;
    let view = views.until(|v| v.mode.as_deref() == Some("plan")).await;
    assert_eq!(view.mode_label, "Plan");
}

#[tokio::test]
async fn the_agents_commands_arrive_once_it_lists_them_and_a_terminal_one_switches_the_session() {
    let mut rig = Rig::new().await;
    let (conversation, mut views) = rig.open(show(vec![], "starting")).await;
    assert!(views.until(|_| true).await.commands.is_empty(), "claude lists its commands only once its process has started");
    let mut listed = show(vec![], "idle");
    listed.as_object_mut().unwrap().remove("items");
    listed["commands"] = json!([
        {"name": "compact", "description": "Clear history", "kind": "command", "insert": "/compact"},
        {"name": "login", "description": "Sign in", "kind": "terminal", "insert": "/login"},
    ]);
    rig.events.event("conversation.changed", listed).await;
    let view = views.until(|v| !v.commands.is_empty()).await;
    assert_eq!(view.commands.iter().map(|c| c.insert.as_str()).collect::<Vec<_>>(), ["/compact", "/login"]);

    let switching = tokio::spawn(async move { conversation.run_in_terminal("/login".into()).await });
    let request = rig.calls.request().await;
    assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("conversation.switch"), json!({"session": "local/s-1", "agent": "claude", "view": "terminal", "send": "/login"})));
    rig.calls.answer(&request, json!({"session": "s-1", "machine": "local", "view": "terminal", "status": "idle", "agent": "claude"})).await;
    switching.await.unwrap().unwrap();
    views.until(|v| !v.in_chat_view).await;
}

#[tokio::test]
async fn two_agents_of_a_session_follow_only_their_own_events_and_every_call_names_its_agent() {
    let mut rig = Rig::new().await;
    let (claude, mut claude_views) = rig.open(show(vec![user("u1", "for claude")], "idle")).await;
    let (pi, mut pi_views) = rig.open_agent("pi", show_of("pi", vec![user("p1", "for pi")], "idle")).await;
    claude_views.until(|_| true).await;
    pi_views.until(|_| true).await;

    rig.events.event("conversation.item", item_of("pi", assistant("p2", "pi says", false))).await;
    pi_views.until(|v| v.turns().len() == 2).await;
    rig.events.event("conversation.item", item_of("claude", user("u2", "claude again"))).await;
    let view = claude_views.until(|v| v.turns().len() == 2).await;
    assert_eq!(view.turns().iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["for claude", "claude again"]);
    let texts = |c: &Conversation| c.view().turns().iter().map(|t| t.text.clone()).collect::<Vec<_>>();
    assert_eq!(texts(&pi), ["for pi", "pi says"], "claude's item never reached pi's chat");

    // An event with no agent name is no one's while the daemon names its agents.
    rig.events.event("conversation.item", json!({"session": "s-1", "machine": "local", "item": user("x", "nobody's")})).await;
    rig.events.event("conversation.item", json!({"session": "s-1", "machine": "local", "terminal": "pi", "item": user("y", "pi by its old field")})).await;
    pi_views.until(|v| v.turns().len() == 3).await;
    assert_eq!((texts(&claude), texts(&pi).len()), (vec!["for claude".to_owned(), "claude again".to_owned()], 3));

    let sending = {
        let pi = pi.clone();
        tokio::spawn(async move { pi.send("hi pi".into(), vec![]).await })
    };
    let request = rig.calls.request().await;
    assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("conversation.send"), json!({"session": "local/s-1", "agent": "pi", "text": "hi pi"})));
    rig.calls.answer(&request, answer_of("pi", "working")).await;
    sending.await.unwrap().unwrap();

    let stopping = tokio::spawn(async move { claude.stop().await });
    let request = rig.calls.request().await;
    assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("conversation.interrupt"), json!({"session": "local/s-1", "agent": "claude"})));
    rig.calls.answer(&request, json!({})).await;
    stopping.await.unwrap().unwrap();

    let answer = Answer::Permission { session: "local/s-1".into(), agent: "pi".into(), request: "r3".into(), allow: false };
    let hub = rig.hub.clone();
    let answering = tokio::spawn(async move { hub.answer(answer).await });
    let request = rig.calls.request().await;
    assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("conversation.answer"), json!({"session": "local/s-1", "agent": "pi", "request": "r3", "allow": false})));
    rig.calls.answer(&request, json!({})).await;
    answering.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_read_or_call_that_answers_after_the_chat_moved_to_another_agent_pushes_nothing() {
    let mut rig = Rig::new().await;
    let (claude, mut claude_views) = rig.open(show(vec![user("u1", "for claude")], "idle")).await;
    claude_views.until(|_| true).await;
    let reloading = {
        let claude = claude.clone();
        tokio::spawn(async move { claude.reload().await })
    };
    let late_read = rig.calls.request().await;
    assert_eq!((late_read["method"].as_str(), late_read["params"].clone()), (Some("conversation.show"), json!({"session": "local/s-1", "agent": "claude"})));
    let sending = {
        let claude = claude.clone();
        tokio::spawn(async move { claude.send("late".into(), vec![]).await })
    };
    let late_send = rig.calls.request().await;

    claude.close();
    let (_pi, mut pi_views) = rig.open_agent("pi", show_of("pi", vec![user("p1", "for pi")], "idle")).await;
    pi_views.until(|_| true).await;

    rig.calls.answer(&late_read, show(vec![user("u1", "for claude"), assistant("a9", "too late", false)], "working")).await;
    rig.calls.answer(&late_send, answer_of("claude", "working")).await;
    reloading.await.unwrap().unwrap();
    sending.await.unwrap().unwrap();
    assert!(claude_views.0.try_recv().is_err(), "the chat that was closed hears nothing of what was in flight");
    assert!(pi_views.0.try_recv().is_err(), "and the chat of the agent now on screen hears nothing of it either");
}

#[tokio::test]
async fn a_daemon_that_names_no_agent_in_its_events_is_followed_for_the_agent_it_read_without_a_name() {
    let mut rig = Rig::new().await;
    let mut older = show(vec![user("u1", "first")], "idle");
    older.as_object_mut().unwrap().remove("agent_name");
    let (_conversation, mut views) = rig.open(older).await;
    views.until(|_| true).await;
    rig.events.event("conversation.item", json!({"session": "s-1", "machine": "local", "item": assistant("a1", "main agent", false)})).await;
    views.until(|v| v.turns().len() == 2).await;
    rig.events.event("conversation.item", json!({"session": "s-1", "machine": "local", "terminal": "pi-2", "item": user("y", "an extra agent")})).await;
    rig.events.event("conversation.item", json!({"session": "s-1", "machine": "local", "item": assistant("a2", "main again", false)})).await;
    let view = views.until(|v| v.turns().len() == 3).await;
    assert_eq!(view.turns().iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["first", "main agent", "main again"]);
}

fn guest_message(id: &str, text: &str, guest: u8, name: &str) -> Value {
    json!({"id": id, "kind": "user", "text": text, "started_at": 1_000, "from": {"guest": guest, "share": "sh-1", "name": name}})
}

fn share_view(state: &str) -> Value {
    json!({"id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": state})
}

/// Each of the person's messages: its words and who the line names, with the guest's colour, and whether it draws the line.
fn senders(view: &ChatView) -> Vec<(String, Option<(String, Option<u8>, bool)>)> {
    view.turns().iter().filter(|t| t.role == ChatRole::User).map(|t| (t.text.clone(), t.sender.as_ref().map(|s| (s.name.clone(), s.series, s.starts)))).collect()
}

fn said(text: &str, sender: Option<(&str, Option<u8>, bool)>) -> (String, Option<(String, Option<u8>, bool)>) {
    (text.to_owned(), sender.map(|(name, series, starts)| (name.to_owned(), series, starts)))
}

#[tokio::test]
async fn a_shared_conversation_names_who_sent_each_message_and_the_end_of_the_share_greys_the_guest() {
    let mut rig = Rig::new().await;
    rig.calls.shares = json!({"shares": [share_view("live")]});
    let items = vec![user("u1", "start here"), guest_message("g1", "try the cache", 2, "Alex Kim"), guest_message("g2", "and the retry", 2, "Alex Kim"), assistant("a1", "On it.", false)];
    let (_conversation, mut views) = rig.open(show(items, "idle")).await;
    let view = views.until(|_| true).await;
    assert_eq!(
        senders(&view),
        [said("start here", Some(("You", None, true))), said("try the cache", Some(("Alex Kim", Some(2), true))), said("and the retry", Some(("Alex Kim", Some(2), false)))],
        "the guest's words alone, its name and colour, and one line for its two messages"
    );

    rig.events.event("share.changed", json!({"machine": "local", "share": share_view("ended")})).await;
    let view = views.until(|v| v.turns()[1].sender.as_ref().is_some_and(|s| s.series.is_none())).await;
    assert_eq!(senders(&view)[..2], [said("start here", Some(("You", None, true))), said("try the cache", Some(("Alex Kim", None, true)))], "a guest's message keeps the lines");
}

#[tokio::test]
async fn a_share_that_starts_names_the_hosts_messages_and_one_that_ends_takes_the_lines_away() {
    let mut rig = Rig::new().await;
    let (_conversation, mut views) = rig.open(show(vec![user("u1", "hi")], "idle")).await;
    let view = views.until(|_| true).await;
    assert_eq!(senders(&view), [said("hi", None)], "an unshared chat looks as before");

    rig.events.event("share.changed", json!({"machine": "local", "share": share_view("pending")})).await;
    let view = views.until(|v| v.turns()[0].sender.is_some()).await;
    assert_eq!(senders(&view), [said("hi", Some(("You", None, true)))]);
    rig.events.event("share.changed", json!({"machine": "local", "share": share_view("ended")})).await;
    let view = views.until(|v| v.turns()[0].sender.is_none()).await;
    assert_eq!(senders(&view), [said("hi", None)]);
}

#[tokio::test]
async fn a_daemon_without_sharing_shows_the_chat_as_before() {
    let mut rig = Rig::new().await;
    let (tx, rx) = mpsc::unbounded_channel();
    let hub = rig.hub.clone();
    let opening = tokio::spawn(async move { hub.open_conversation("local/s-1".into(), "claude".into(), Arc::new(Chat(Mutex::new(tx)))).await });
    for _ in 0..2 {
        let mut line = String::new();
        rig.calls.reader.read_line(&mut line).await.unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        let result = match request["method"].as_str().unwrap() {
            "share.list" => Err(ktrlr_proto::RpcError::new(ErrorKind::UnknownMethod, "unknown method share.list")),
            "conversation.show" => Ok(show(vec![user("u1", "<guest name=\"Alex\">hi</guest>")], "idle")),
            other => panic!("unexpected call {other}"),
        };
        rig.calls.send(reply(request["id"].clone(), result)).await;
    }
    opening.await.unwrap().unwrap();
    let view = Views(rx).until(|_| true).await;
    assert_eq!(senders(&view), [said("<guest name=\"Alex\">hi</guest>", None)]);
}

#[tokio::test]
async fn a_share_list_that_never_answers_keeps_no_chat_from_opening_and_a_late_one_adds_the_lines() {
    let mut rig = Rig::new().await;
    let (tx, rx) = mpsc::unbounded_channel();
    let hub = rig.hub.clone();
    let opening = tokio::spawn(async move { hub.open_conversation("local/s-1".into(), "claude".into(), Arc::new(Chat(Mutex::new(tx)))).await });
    let mut held = None;
    for _ in 0..2 {
        let mut line = String::new();
        rig.calls.reader.read_line(&mut line).await.unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        match request["method"].as_str().unwrap() {
            "share.list" => held = Some(request),
            "conversation.show" => rig.calls.answer(&request, show(vec![user("u1", "hi")], "idle")).await,
            other => panic!("unexpected call {other}"),
        }
    }
    let _conversation = opening.await.unwrap().unwrap();
    let mut views = Views(rx);
    assert_eq!(senders(&views.until(|_| true).await), [said("hi", None)], "the chat opened with the list still unanswered");
    rig.events.event("conversation.item", item_event(assistant("a1", "Hello", false))).await;
    views.until(|v| v.turns().len() == 2).await;

    rig.calls.answer(&held.unwrap(), json!({"shares": [share_view("live")]})).await;
    let view = views.until(|v| v.turns()[0].sender.is_some()).await;
    assert_eq!(senders(&view), [said("hi", Some(("You", None, true)))]);
}
