//! The hub over its demo, as the app drives it: the first snapshot, the conversations, the answers, a streamed reply, the
//! session lifecycle and the terminals. Each test waits on what the listeners hear. Time is paused where the daemon alone
//! paces the demo, so its pacing costs nothing; the terminals run on their own threads, in real time.

mod support;

use ktrlr_mobile::asks::{AskPicks, ask_answer};
use ktrlr_mobile::chat::{ChatRole, ChatStatus, ChatTurn, ChatView};
use ktrlr_mobile::conversation::{Conversation, ConversationListener, SendOutcome};
use ktrlr_mobile::hub::{Hub, LinkState};
use ktrlr_mobile::lifecycle::{RecycleOutcome, SessionAction};
use ktrlr_mobile::model::{HubError, Session, Snapshot};
use ktrlr_mobile::needs_you::{NeedsYouItem, NeedsYouSource};
use ktrlr_mobile::new_session::{NewSessionForm, NewSessionMode};
use ktrlr_mobile::parts::NewPart;
use ktrlr_mobile::terminal::{TermKey, TermKeyCode, Terminal, TerminalListener};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::heard::{Listened, listener};
use tokio::sync::mpsc;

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

async fn demo() -> (Arc<Hub>, Listened) {
    let (listener, mut heard) = listener();
    let hub = Hub::demo(listener);
    hub.start().await;
    heard.connected().await;
    (hub, heard)
}

async fn open(hub: &Hub, session: &str, agent: &str) -> (Arc<Conversation>, Views) {
    let (tx, rx) = mpsc::unbounded_channel();
    let conversation = hub.open_conversation(session.into(), agent.into(), Arc::new(Chat(Mutex::new(tx)))).await.unwrap();
    (conversation, Views(rx))
}

fn named<'a>(snapshot: &'a Snapshot, name: &str) -> &'a Session {
    snapshot.sessions.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("no session {name}"))
}

fn item(snapshot: &Snapshot, source: NeedsYouSource) -> NeedsYouItem {
    snapshot.needs_you.iter().find(|item| item.source == source).unwrap_or_else(|| panic!("nothing from {source:?}")).clone()
}

fn says(view: &ChatView, words: &str) -> bool {
    view.turns().iter().any(|t| t.role == ChatRole::Assistant && !t.streaming && t.text.contains(words))
}

fn last_answer(view: &ChatView) -> Option<ChatTurn> {
    view.turns().iter().rev().find(|t| t.role == ChatRole::Assistant).map(|t| (*t).clone())
}

#[tokio::test(start_paused = true)]
async fn the_first_snapshot_shows_two_machines_their_sessions_and_what_needs_you() {
    let (hub, _heard) = demo().await;
    let snapshot = hub.snapshot();
    assert_eq!(hub.link(), LinkState::Connected { kex: "demo".into(), post_quantum: false });
    assert_eq!(snapshot.machines.iter().map(|m| (m.name.as_str(), m.link.as_str())).collect::<Vec<_>>(), [("local", "connected"), ("demo-box", "connected")]);
    assert_eq!(snapshot.machines[0].target.as_deref(), Some("demo-mac"));
    let count = |wanted: fn(&Session) -> bool| snapshot.sessions.iter().filter(|s| wanted(s)).count();
    assert_eq!((snapshot.sessions.len(), count(|s| s.state == "stopped"), count(|s| s.machine == "demo-box"), count(|s| s.kind == "chat")), (7, 1, 1, 1));
    let repos: BTreeSet<&str> = snapshot.sessions.iter().map(|s| s.repo.as_str()).filter(|r| !r.is_empty()).collect();
    assert_eq!(repos, BTreeSet::from(["acme/recipes", "acme/website"]));
    assert_eq!(snapshot.loose_terminals.len(), 1);
    assert_eq!(snapshot.workspaces.len(), 2);
    assert_eq!(snapshot.feeds.len(), 4);
    assert!(snapshot.sessions.iter().all(|s| s.updated_ms > 0 && s.updated_ms <= snapshot.as_of_ms));
    assert_eq!(snapshot.needs_you.len(), 3);
    let gone = snapshot.needs_you.iter().find(|item| item.title == "old-photos").expect("the ask of a session that is gone");
    assert_eq!((gone.session.as_deref(), gone.ask.as_ref().map(|ask| ask.questions.len())), (None, Some(2)));
    assert_eq!(item(&snapshot, NeedsYouSource::Permission).title, "import-from-url");
    assert_eq!(item(&snapshot, NeedsYouSource::Ask).options.len(), 3);
    assert!(snapshot.sessions.iter().any(|s| s.status.as_deref() == Some("working") && s.name == "fix-unit-conversion"));
}

#[tokio::test(start_paused = true)]
async fn every_conversation_opens_with_something_to_read() {
    let (hub, _heard) = demo().await;
    let mut diffs = 0;
    for session in hub.snapshot().sessions {
        let (_conversation, mut views) = open(&hub, &session.id, "claude").await;
        let view = views.until(|_| true).await;
        assert!(view.in_chat_view && !view.turns().is_empty(), "{}", session.name);
        assert_eq!(view.status == ChatStatus::Stopped, session.state == "stopped", "{}", session.name);
        diffs += view.turns().iter().filter_map(|t| t.tool.as_ref()).map(|tool| tool.diffs.len()).sum::<usize>();
    }
    assert!(diffs >= 2);
}

#[tokio::test(start_paused = true)]
async fn answering_the_permission_and_the_ask_clears_them_and_the_agents_finish() {
    let (hub, mut heard) = demo().await;
    let permission = item(&hub.snapshot(), NeedsYouSource::Permission);
    let (_first, mut first) = open(&hub, permission.session.as_deref().unwrap(), "claude").await;
    assert!(first.until(|_| true).await.ask.is_some());

    hub.answer(permission.options[0].answer.clone().unwrap()).await.unwrap();
    heard.snapshot(|s| s.needs_you.iter().all(|i| i.source != NeedsYouSource::Permission)).await;
    let view = first.until(|v| says(v, "source_url") && v.status == ChatStatus::Idle).await;
    assert!(view.ask.is_none());

    let ask = item(&hub.snapshot(), NeedsYouSource::Ask);
    let (_second, mut second) = open(&hub, ask.session.as_deref().unwrap(), "claude").await;
    hub.answer(ask.options[1].answer.clone().unwrap()).await.unwrap();
    heard.snapshot(|s| s.needs_you.iter().all(|i| i.id != ask.id)).await;
    let outlived = item(&hub.snapshot(), NeedsYouSource::Ask).ask.unwrap();
    let picks = ["q1", "q2"].map(|question| AskPicks { question: question.into(), picks: vec![1], text: None });
    hub.answer(ask_answer(outlived, picks.to_vec(), Some("Keep a copy".into())).unwrap()).await.unwrap();
    heard.snapshot(|s| s.needs_you.is_empty()).await;
    second.until(|v| says(v, "**Family** it is") && v.status == ChatStatus::Idle).await;
    heard.snapshot(|s| s.sessions.iter().filter(|s| s.status.as_deref() == Some("done")).count() == 3).await;
    assert!(matches!(hub.answer(ask.options[1].answer.clone().unwrap()).await, Err(HubError::Failed { kind, .. }) if kind == "not_found"));
}

#[tokio::test(start_paused = true)]
async fn a_message_to_the_agent_that_asks_withdraws_its_question() {
    let (hub, mut heard) = demo().await;
    let ask = item(&hub.snapshot(), NeedsYouSource::Ask);
    let (conversation, mut views) = open(&hub, ask.session.as_deref().unwrap(), "claude").await;
    conversation.send("Highlight none of them".into(), Vec::new()).await.unwrap();
    heard.snapshot(|s| s.needs_you.iter().all(|i| i.id != ask.id)).await;
    views.until(|v| says(v, "nothing ran") && v.status == ChatStatus::Idle).await;
}

#[tokio::test(start_paused = true)]
async fn a_message_is_echoed_and_answered_in_pieces() {
    let (hub, _heard) = demo().await;
    let id = named(&hub.snapshot(), "dark-mode").id.clone();
    let (conversation, mut views) = open(&hub, &id, "claude").await;
    assert_eq!(conversation.send("Add a switch too".into(), Vec::new()).await.unwrap(), SendOutcome::Held);
    let partial = views.until(|v| last_answer(v).is_some_and(|t| t.streaming)).await;
    assert_eq!(partial.status, ChatStatus::Working);
    let done = views.until(|v| v.status == ChatStatus::Idle && says(v, "nothing ran")).await;
    assert!(done.turns().iter().any(|t| t.role == ChatRole::User && t.text == "Add a switch too"));
    let answer = last_answer(&done).unwrap().text;
    assert!(answer.len() > last_answer(&partial).unwrap().text.len() && answer.contains("**demo**") && answer.ends_with("for real."), "{answer}");
}

#[tokio::test(start_paused = true)]
async fn interrupt_stops_the_answer_where_it_is() {
    let (hub, _heard) = demo().await;
    let snapshot = hub.snapshot();
    let (conversation, mut views) = open(&hub, &named(&snapshot, "dark-mode").id, "claude").await;
    conversation.send("Go on".into(), Vec::new()).await.unwrap();
    views.until(|v| last_answer(v).is_some_and(|t| t.streaming)).await;
    conversation.stop().await.unwrap();
    let stopped = views.until(|v| v.status == ChatStatus::Idle).await;
    assert!(stopped.turns().iter().any(|t| t.role == ChatRole::Notice && t.text == "Interrupted"));
    assert!(!says(&stopped, "for real."));

    // A whole answer elsewhere takes longer than what was left of the stopped one.
    let (other, mut others) = open(&hub, &named(&snapshot, "image-pipeline").id, "claude").await;
    other.send("And you".into(), Vec::new()).await.unwrap();
    others.until(|v| says(v, "for real.")).await;
    conversation.reload().await.unwrap();
    assert_eq!(conversation.view().turns(), stopped.turns());
}

fn form(mode: NewSessionMode) -> NewSessionForm {
    NewSessionForm { machine: "local".into(), mode, repo: None, workspace: None, name: String::new(), prompt: String::new(), agent: None, resume: None }
}

#[tokio::test(start_paused = true)]
async fn a_created_session_answers_its_prompt() {
    let (hub, mut heard) = demo().await;
    let choices = hub.new_session_choices("local".into()).await.unwrap();
    assert_eq!((choices.repos.len(), choices.workspaces.len(), choices.agents.len()), (2, 1, 2));
    assert_eq!(hub.new_session_default_agent("local".into(), Some(choices.repos[0].clone())).await.as_deref(), Some("claude"));
    let code = NewSessionForm { repo: Some(choices.repos[0].clone()), prompt: "Add a shopping list".into(), ..form(NewSessionMode::Code) };
    assert!(hub.past_conversations(code.clone(), String::new()).await.unwrap().conversations.is_empty());
    let created = hub.create_session(code).await.unwrap();
    heard.snapshot(|s| s.sessions.iter().any(|s| s.id == created.id && s.repo == "acme/recipes")).await;
    let (_conversation, mut views) = open(&hub, &created.id, "claude").await;
    views.until(|v| says(v, "nothing ran") && v.status == ChatStatus::Idle).await;
    assert_eq!(hub.create_failure(created.run_id.unwrap()).await.unwrap(), None);

    let chat = NewSessionForm { workspace: Some(choices.workspaces[0].clone()), name: "ideas".into(), ..form(NewSessionMode::Chat) };
    let created = hub.create_session(chat).await.unwrap();
    let snapshot = heard.snapshot(|s| s.sessions.iter().any(|s| s.id == created.id)).await;
    assert_eq!(named(&snapshot, "ideas").kind, "chat");
    let (conversation, mut views) = open(&hub, &created.id, "claude").await;
    conversation.send("hello".into(), Vec::new()).await.unwrap();
    views.until(|v| says(v, "nothing ran")).await;
}

#[tokio::test(start_paused = true)]
async fn a_session_stops_starts_renames_and_recycles_and_a_reconnect_keeps_it_so() {
    let (hub, mut heard) = demo().await;
    let id = named(&hub.snapshot(), "pricing-page").id.clone();

    hub.run_session_action(id.clone(), SessionAction::Stop).await.unwrap();
    heard.snapshot(|s| named(s, "pricing-page").state == "stopped" && s.needs_you.len() == 2).await;
    hub.run_session_action(id.clone(), SessionAction::Start).await.unwrap();
    heard.snapshot(|s| named(s, "pricing-page").state == "active" && !named(s, "pricing-page").terminals.is_empty()).await;
    hub.rename_session(id.clone(), "plans-page".into()).await.unwrap();
    heard.snapshot(|s| s.sessions.iter().any(|s| s.name == "plans-page")).await;
    assert!(hub.recycle_risk(id.clone()).await.unwrap().dirty.is_empty());
    assert_eq!(hub.recycle_session(id.clone()).await.unwrap(), RecycleOutcome::Recycled);
    heard.snapshot(|s| s.sessions.iter().all(|s| s.id != id)).await;

    hub.stop().await;
    hub.start().await;
    heard.connected().await;
    assert_eq!(hub.snapshot().sessions.len(), 6);
}

#[tokio::test(start_paused = true)]
async fn an_agent_opens_and_closes_and_a_chat_ends_with_its_last_one() {
    let (hub, mut heard) = demo().await;
    let snapshot = hub.snapshot();
    let id = named(&snapshot, "dark-mode").id.clone();
    let part = hub.open_part(id.clone(), NewPart::Agent { agent: "codex".into(), resume: None }).await.unwrap();
    assert_eq!(part, "agent:codex");
    assert!(hub.session_conversations(id.clone(), "codex".into(), String::new()).await.unwrap().note.is_some());
    hub.close_part(id.clone(), part).await.unwrap();
    assert!(named(&hub.snapshot(), "dark-mode").agents.iter().any(|a| a.name == "codex" && a.state == "closed"));

    let chat = named(&snapshot, "meal-plan-ideas").id.clone();
    hub.close_part(chat, "agent:claude".into()).await.unwrap();
    heard.snapshot(|s| named(s, "meal-plan-ideas").state == "stopped").await;
}

#[tokio::test(start_paused = true)]
async fn a_message_that_was_never_taken_can_be_dismissed() {
    let (hub, _heard) = demo().await;
    let id = named(&hub.snapshot(), "search-ranking").id.clone();
    let (conversation, mut views) = open(&hub, &id, "claude").await;
    let turn = views.until(|_| true).await.turns().iter().find(|t| t.not_sent.is_some()).unwrap().id.clone();
    conversation.dismiss(turn.clone()).await.unwrap();
    views.until(|v| v.turns().iter().all(|t| t.id != turn)).await;
}

#[tokio::test(start_paused = true)]
async fn an_idle_demo_stays_connected() {
    let (hub, mut heard) = demo().await;
    // timing: the names of its parts arrive a moment after the first snapshot.
    tokio::time::sleep(Duration::from_secs(20)).await;
    heard.drain();
    // timing: a clock under test, several times the 45 s of silence the hub allows.
    tokio::time::sleep(Duration::from_secs(200)).await;
    assert!(matches!(hub.link(), LinkState::Connected { .. }));
    assert_eq!(heard.drain(), 0, "and it never had to read again");
}

struct Watch {
    dirty: mpsc::UnboundedSender<()>,
    closed: mpsc::UnboundedSender<String>,
}

impl TerminalListener for Watch {
    fn on_dirty(&self) {
        let _ = self.dirty.send(());
    }

    fn on_closed(&self, reason: String) {
        let _ = self.closed.send(reason);
    }
}

/// An open terminal and the screen it has drawn so far.
struct Screen {
    terminal: Arc<Terminal>,
    rows: BTreeMap<u16, String>,
    cols: u16,
    dirty: mpsc::UnboundedReceiver<()>,
    closed: mpsc::UnboundedReceiver<String>,
}

impl Screen {
    async fn open(hub: &Hub, address: &str) -> Screen {
        let (dirty_tx, dirty) = mpsc::unbounded_channel();
        let (closed_tx, closed) = mpsc::unbounded_channel();
        let listener = Arc::new(Watch { dirty: dirty_tx, closed: closed_tx });
        let terminal = hub.open_terminal(address.to_owned(), 60, 30, support::hive_palette(), listener).await.expect("open a demo terminal");
        Screen { terminal, rows: BTreeMap::new(), cols: 0, dirty, closed }
    }

    fn read(&mut self) -> String {
        let frame = self.terminal.frame();
        self.cols = frame.cols;
        self.rows.retain(|index, _| *index < frame.rows);
        for row in frame.dirty {
            self.rows.insert(row.index, row.runs.iter().map(|run| run.text.as_str()).collect::<String>().trim_end().to_owned());
        }
        self.rows.values().cloned().collect::<Vec<_>>().join("\n").trim_end().to_owned()
    }

    async fn until(&mut self, wanted: impl Fn(&str) -> bool) -> String {
        loop {
            let text = self.read();
            if wanted(&text) {
                return text;
            }
            self.dirty.recv().await.expect("the terminal is gone");
        }
    }

    async fn shows(&mut self, words: &str) -> String {
        self.until(|text| text.contains(words)).await
    }

    fn enter(&self, line: &str) {
        self.terminal.text(format!("{line}\n"));
    }

    fn key(&self, key: TermKeyCode, ctrl: bool) {
        self.terminal.key(TermKey { key, ctrl, alt: false, shift: false });
    }
}

fn shell_of(snapshot: &Snapshot, session: &str) -> String {
    named(snapshot, session).terminals[0].address.clone()
}

const PROMPT: &str = "demo@demo-mac ~/code/recipes %";

#[tokio::test(flavor = "multi_thread")]
async fn a_shell_answers_and_shows_the_same_screen_when_it_is_opened_again() {
    let (hub, _heard) = demo().await;
    let snapshot = hub.snapshot();

    let mut website = Screen::open(&hub, &shell_of(&snapshot, "dark-mode")).await;
    let first = website.shows("Type help.").await;
    assert!(first.contains("% git log") && first.contains("start the website"), "{first}");
    assert!(first.ends_with("demo@demo-mac ~/code/website %"), "{first}");
    let mut boxed = Screen::open(&hub, &shell_of(&snapshot, "image-pipeline")).await;
    assert!(!boxed.shows("demo@demo-box ~/code/").await.contains("Type help."), "only the first terminal hints");

    let address = snapshot.loose_terminals[0].address.clone();
    let mut loose = Screen::open(&hub, &address).await;
    loose.shows(PROMPT).await;
    loose.enter("help");
    loose.until(|text| text.contains("this list") && text.ends_with(PROMPT)).await;
    loose.terminal.text("7".into());
    loose.until(|text| text.ends_with("% 7")).await;
    loose.key(TermKeyCode::Backspace, false);

    // Narrower than the prompt, so what is typed wraps and the backspaces have to go back up a line.
    loose.terminal.resize(30, 30, 9, 18);
    loose.terminal.text("echo abcdefgh".into());
    loose.shows("abcdefgh").await;
    assert_eq!(loose.cols, 30);
    for _ in 0.."abcdefgh".len() {
        loose.key(TermKeyCode::Backspace, false);
    }
    loose.enter("kept");
    loose.until(|text| text.lines().any(|line| line == "kept")).await;
    loose.terminal.close();

    let mut again = Screen::open(&hub, &address).await;
    let old = again.shows("this list").await;
    assert!(old.lines().any(|line| line == "kept") && !old.contains("abcdefgh"), "{old}");
    again.enter("echo back again");
    again.until(|text| text.lines().any(|line| line == "back again")).await;
    again.key(TermKeyCode::Up, false);
    again.until(|text| text.ends_with("% echo back again")).await;
}

fn held_name<'a>(snapshot: &'a Snapshot, address: &str) -> Option<&'a str> {
    snapshot.loose_terminals.iter().find(|t| t.address == address)?.held.as_ref()?.name.as_deref()
}

#[tokio::test(flavor = "multi_thread")]
async fn terminals_start_take_a_name_and_close_and_the_snapshot_follows() {
    let (hub, mut heard) = demo().await;
    let HubError::Failed { kind, .. } = hub.start_terminal("local".into(), Some("/nowhere".into())).await.unwrap_err();
    assert_eq!(kind, "spawn_failed");

    let started = hub.start_terminal("demo-box".into(), Some("~/code/website".into())).await.unwrap();
    assert!(started.address.starts_with("demo-box/t") && started.name == "zsh", "{started:?}");
    heard.snapshot(|s| s.loose_terminals.iter().any(|t| t.address == started.address && t.machine == "demo-box")).await;
    let mut screen = Screen::open(&hub, &started.address).await;
    screen.shows("demo@demo-box ~/code/website %").await;
    hub.rename_terminal("demo-box".into(), started.address.clone(), "site logs".into()).await.unwrap();
    heard.snapshot(|s| held_name(s, &started.address) == Some("site logs")).await;
    hub.close_terminal(started.address.clone()).await.unwrap();
    heard.snapshot(|s| s.loose_terminals.iter().all(|t| t.address != started.address)).await;
    assert_eq!(screen.closed.recv().await.as_deref(), Some("exited"));

    let id = named(&hub.snapshot(), "dark-mode").id.clone();
    let part = hub.open_part(id.clone(), NewPart::Terminal).await.unwrap();
    let address = part.strip_prefix("terminal:").unwrap().to_owned();
    heard.snapshot(|s| named(s, "dark-mode").terminals.iter().any(|t| t.address == address)).await;
    hub.rename_part(id.clone(), part.clone(), "preview".into()).await.unwrap();
    heard.snapshot(|s| named(s, "dark-mode").held.iter().any(|held| held.id == part && held.name.as_deref() == Some("preview"))).await;
    hub.close_part(id.clone(), part).await.unwrap();
    heard.snapshot(|s| named(s, "dark-mode").terminals.iter().all(|t| t.address != address)).await;

    let mut shell = Screen::open(&hub, &shell_of(&hub.snapshot(), "dark-mode")).await;
    hub.run_session_action(id, SessionAction::Stop).await.unwrap();
    assert_eq!(shell.closed.recv().await.as_deref(), Some("exited"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_run_prints_in_steps_and_ctrl_c_stops_it() {
    let (hub, _heard) = demo().await;
    let mut screen = Screen::open(&hub, &hub.snapshot().loose_terminals[0].address).await;
    screen.shows(PROMPT).await;

    screen.enter("bun test");
    screen.shows("bun test (demo)").await;
    screen.shows("(pass) scales cups to pints").await;
    screen.key(TermKeyCode::Character { text: "c".into() }, true);
    // That the rest never prints is the shell's own test, which needs no clock: this run may end before the key gets there.
    screen.until(|text| text.contains("^C") && text.ends_with(PROMPT)).await;

    screen.enter("bun test");
    screen.until(|text| text.contains("Ran 4 tests") && text.ends_with(PROMPT)).await;
}

fn sources(directory: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(directory).unwrap().map(|entry| entry.unwrap().path());
    entries.flat_map(|path| if path.is_dir() { sources(&path) } else { vec![path] }).collect()
}

fn source_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn phone_sources() -> String {
    let demo = source_root().join("demo");
    let files = sources(&source_root()).into_iter().filter(|path| !path.starts_with(&demo));
    files.map(|path| std::fs::read_to_string(path).unwrap().split("#[cfg(test)]").next().unwrap().to_owned()).collect()
}

/// The catalog holds the daemon's ops only. What the phone sends over the core channel is the next test's.
#[test]
fn the_demo_knows_every_op_the_phone_uses() {
    let catalog: serde_json::Value = serde_json::from_str(include_str!("../../../api/ktrl-ops.json")).unwrap();
    let phone = phone_sources();
    let used: BTreeSet<&str> = catalog["ops"].as_array().unwrap().iter().map(|op| op["name"].as_str().unwrap()).filter(|name| phone.contains(&format!("\"{name}\""))).collect();
    assert!(used.contains("session.list") && used.contains("conversation.send"), "the scan finds the calls: {used:?}");
    let known: BTreeSet<&str> = ktrlr_mobile::demo::op_names().into_iter().collect();
    let unknown: Vec<&&str> = used.iter().filter(|name| !known.contains(*name)).collect();
    assert!(unknown.is_empty(), "teach the demo daemon (src/demo/ops.rs) these ops: {unknown:?}");
}

#[test]
fn the_demo_core_knows_every_method_the_phone_calls_on_it() {
    let phone = phone_sources();
    let core = std::fs::read_to_string(source_root().join("demo/core.rs")).unwrap();
    let calls = ["core.call(\"", "core.call_timeout(\""].into_iter().flat_map(|call| phone.split(call).skip(1));
    let used: BTreeSet<&str> = calls.map(|rest| rest.split('"').next().unwrap()).collect();
    assert!(used.contains("doc.get") && used.contains("terminal.kill"), "the scan finds the calls: {used:?}");
    let unknown: Vec<&&str> = used.iter().filter(|method| !core.contains(&format!("\"{method}\" =>"))).collect();
    assert!(unknown.is_empty(), "teach the demo core (src/demo/core.rs) these methods: {unknown:?}");
}

#[test]
fn the_demo_reaches_no_network_file_or_process_and_its_words_are_plain() {
    let files = sources(&source_root().join("demo"));
    assert!(files.len() > 5);
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for forbidden in ["std::net", "tokio::net", "std::fs", "tokio::fs", "std::process", "tokio::process", "std::{", "tokio::{", "TcpStream"] {
            assert!(!text.contains(forbidden), "{} names {forbidden}", file.display());
        }
        assert!(text.is_ascii(), "{} holds a dash, an emoji or another character outside ASCII", file.display());
    }
}
