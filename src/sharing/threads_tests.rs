use std::sync::{Arc, Mutex};

use gpui::{AppContext as _, Entity, ParentElement as _, Styled as _, TestAppContext, VisualTestContext};
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::{Act, Board, DiffRow, Letters, Source, call_for, refused_send, rows_label};
use crate::daemon;
use crate::diff_view::data::Side as DiffSide;
use crate::sessions::calls::SessionCalls;
use crate::sharing::documents::DocumentsView;

const BODY: &str = "# Plan\n\nThe form asks for the **postal code** first.\n\n- One [street](https://example.com/a) line\n- A city\n\nThe form asks again.\n";

/// A daemon that joined a share with one document, and keeps what it was asked to do.
#[derive(Default)]
struct Daemon {
    threads: Mutex<Vec<Value>>,
    send: Mutex<Option<Value>>,
    acts: Mutex<Vec<Value>>,
    refuse: Mutex<Option<String>>,
    unlisted: Mutex<bool>,
}

impl SessionCalls for Daemon {
    fn risk(&self, _: &str) -> Result<crate::session_risk::Risk, String> {
        Err("not a session".to_owned())
    }

    fn lifecycle(&self, command: &str, params: Value) -> Result<Value, RpcError> {
        match command {
            "share.joined_documents" => Ok(json!({ "documents": [{ "id": "d-1", "folder": "", "name": "plan.md", "title": "Plan", "kind": "markdown" }], "left_out": 0 })),
            "share.joined_document" => Ok(json!({ "state": "ready", "body": BODY, "body_line": 5, "front_matter": { "status": "draft" }, "revision": 1 })),
            "share.joined_threads" => Ok(json!({ "listed": !*self.unlisted.lock().unwrap(), "revision": 7, "threads": *self.threads.lock().unwrap(), "send": *self.send.lock().unwrap() })),
            "share.joined_thread" => {
                self.acts.lock().unwrap().push(params);
                match self.refuse.lock().unwrap().clone() {
                    Some(why) => Err(RpcError::new(ErrorKind::Conflict, why)),
                    None => Ok(json!({})),
                }
            }
            other => panic!("{other} is no call of the pane"),
        }
    }
}

impl Daemon {
    fn with(threads: Vec<Value>) -> Arc<Daemon> {
        Arc::new(Daemon { threads: Mutex::new(threads), ..Daemon::default() })
    }

    fn acts(&self) -> Vec<Value> {
        std::mem::take(&mut *self.acts.lock().unwrap())
    }
}

fn guest(id: u8, name: &str) -> Value {
    json!({ "kind": "guest", "guest": id, "name": name })
}

fn thread(id: &str, line: u32, quote: &str, by: Value) -> Value {
    json!({ "id": id, "revision": 1, "quote": quote, "line": line, "by": by, "comments": [{ "id": "c1", "by": by, "text": format!("about {quote}"), "at": 1_700_000_000_000_u64 }] })
}

/// Text is selected only under a selection layer, which the app's window has.
struct Host(Entity<DocumentsView>);

impl gpui::Render for Host {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        gpui::div().size_full().child(gpui_base::TextSelectionLayer).child(self.0.clone())
    }
}

/// What a guest may do at a host from before threads.
const OLD_HOST: &[&str] = &["propose", "chat"];

fn joined(id: &str, state: &str, can: &[&str]) {
    let can: Vec<&str> = can.iter().copied().chain((can != OLD_HOST).then_some("read_threads")).collect();
    let view =
        json!({ "id": id, "machine": "local", "state": state, "host": "Priya", "agent": "claude", "parts": ["agent", "documents"], "documents_revision": 1, "created_at": 1, "you": 2, "can": can });
    daemon::apply_joined_for_test("local", view);
}

fn open<'a>(cx: &'a mut TestAppContext, id: &str, can: &[&str], daemon: &Arc<Daemon>) -> (Entity<DocumentsView>, &'a mut VisualTestContext) {
    cx.update(gpui_base::init);
    cx.update(ktrlr_shell::init);
    joined(id, "live", can);
    let (share, calls) = (format!("local/{id}"), daemon.clone());
    let (host, cx) = cx.add_window_view(|_, cx| {
        let pane = cx.new(|cx| DocumentsView::new(share, calls, cx));
        cx.observe(&pane, |_, _, cx| cx.notify()).detach();
        Host(pane)
    });
    let view = host.read_with(cx, |host, _| host.0.clone());
    cx.simulate_resize(gpui::size(gpui::px(1_200.0), gpui::px(900.0)));
    draw(cx);
    view.update(cx, |view, cx| view.show("plan.md", cx));
    draw(cx);
    draw(cx);
    (view, cx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn drawn(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.debug_bounds(id).is_some()
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is drawn")).center();
    cx.simulate_click(at, Default::default());
    draw(cx);
}

/// `share.joined.thread`: the threads of the document changed.
fn news(id: &str, view: &Entity<DocumentsView>, cx: &mut VisualTestContext) {
    daemon::apply_event_for_test(json!({ "seq": 1, "machine": "local", "type": "share.joined.thread", "data": { "machine": "local", "joined": id, "document": "d-1" } }));
    let threads = view.read_with(cx, |view, _| view.threads_for_test());
    threads.update(cx, |threads, cx| threads.follow(cx));
    draw(cx);
}

fn found<'a>(source: &'a str, quote: &str, line: usize) -> Option<&'a str> {
    let hint = source.match_indices('\n').nth(line.wrapping_sub(2)).map_or(0, |(at, _)| at + 1);
    Letters::of(source).find(source, quote, hint).map(|at| &source[at])
}

#[test]
fn a_quote_is_found_under_the_marks_of_the_text_and_nearest_to_its_line() {
    assert_eq!(found(BODY, "the postal code first", 3), Some("the **postal code** first"));
    assert_eq!(found(BODY, "The form asks", 3), Some("The form asks"));
    let again = Letters::of(BODY).find(BODY, "The form asks", BODY.rfind("The form").unwrap()).unwrap();
    assert_eq!(again.start, BODY.rfind("The form").unwrap(), "the second one, which is on that line");
    assert_eq!(found(BODY, "One street line\nA city", 5), Some("One [street](https://example.com/a) line\n- A city"), "over two items of a list");
    assert_eq!(found(BODY, "One [street](https://example.com/a) line", 5), Some("One [street](https://example.com/a) line"), "a quote that kept its marks");
    assert_eq!((found(BODY, "gone", 1), found(BODY, " \n", 1), found("", "x", 1)), (None, None, None));
    assert_eq!(found("Größe: é日本", "é日本", 1), Some("é日本"), "a mark ends after a whole character");
    assert_eq!(found("a\n\nword\n", "word", 900), Some("word"), "a line past the end");
}

#[test]
fn a_quote_whose_second_line_is_far_away_marks_the_first() {
    let far = format!("one\n\n{}\n\ntwo\n", "x".repeat(super::LINE_GAP + 1));
    assert_eq!(found(&far, "one\ntwo", 1), Some("one"));
}

#[test]
fn each_action_is_one_call_of_the_host_or_one_to_the_host() {
    let (hosted, joined) = (Source::Hosted("box/sh-1".into()), Source::Joined("local/sj-1".into()));
    let resolve = |source, reopen| call_for(source, "a.md", false, Act::Resolve { thread: "box/k3".into(), reopen });
    assert_eq!(resolve(&hosted, true), ("share.resolve", json!({ "thread": "box/k3", "reopen": true })));
    assert_eq!(resolve(&joined, true), ("share.joined_thread", json!({ "joined": "local/sj-1", "document": "a.md", "act": "reopen", "thread": "box/k3" })));
    assert_eq!(resolve(&joined, false).1["act"], "resolve");
    assert_eq!(call_for(&hosted, "a.md", false, Act::Send { seen: 4 }), ("share.send_threads", json!({ "share": "box/sh-1", "document": "a.md", "seen": 4 })));
    assert_eq!(call_for(&hosted, "a.md", false, Act::Delete { thread: "k3".into(), comment: "c1".into() }), ("share.delete_comment", json!({ "thread": "k3", "comment": "c1" })));
}

#[test]
fn a_comment_on_rows_of_the_diff_and_its_send_name_the_diff_not_a_document() {
    let (hosted, joined) = (Source::Hosted("box/sh-1".into()), Source::Joined("local/sj-1".into()));
    let (start, end) = (DiffRow { side: DiffSide::Additions, line: 12 }, DiffRow { side: DiffSide::Deletions, line: 7 });
    let act = || Act::StartDiff { file: "src/form.rs".into(), version: "v1".into(), start, end, text: "why?".into() };
    let wire = (json!({ "side": "new", "line": 12 }), json!({ "side": "old", "line": 7 }));
    assert_eq!(
        call_for(&hosted, "", true, act()),
        ("share.comment", json!({ "share": "box/sh-1", "document": "src/form.rs", "diff": true, "diff_version": "v1", "start": wire.0, "end": wire.1, "text": "why?" }))
    );
    assert_eq!(
        call_for(&joined, "", true, act()),
        ("share.joined_thread", json!({ "joined": "local/sj-1", "act": "start_diff", "file": "src/form.rs", "diff_version": "v1", "start": wire.0, "end": wire.1, "text": "why?" }))
    );
    assert_eq!(call_for(&hosted, "", true, Act::Send { seen: 4 }), ("share.send_threads", json!({ "share": "box/sh-1", "diff": true, "seen": 4 })));
    assert_eq!(call_for(&joined, "", true, Act::Send { seen: 4 }), ("share.joined_thread", json!({ "joined": "local/sj-1", "act": "send_diff", "seen": 4 })));
    assert_eq!(call_for(&joined, "", true, Act::Resolve { thread: "box/k3".into(), reopen: false }).1.get("document"), None, "a thread on the diff names no document");
}

#[test]
fn the_hosts_threads_on_the_diff_make_one_board_file_by_file() {
    let thread = |id: &str, line: u32| json!({ "id": id, "quote": "+x", "line": line, "span": { "start": { "side": "new", "line": line }, "end": { "side": "new", "line": line + 1 } }, "by": { "kind": "host" }, "comments": [] });
    let answer = json!({ "documents": [
        { "document": "b.rs", "diff": true, "revision": 9, "to_send": 3, "threads": [thread("k2", 4)] },
        { "document": "a.rs", "diff": true, "revision": 9, "to_send": 3, "threads": [thread("k3", 8), thread("k1", 2)] },
        { "document": "plan.md", "revision": 2, "to_send": 1, "threads": [thread("k9", 1)] },
    ] });
    let board = Board::of(&Source::Hosted("local/sh-1".into()), "", true, &answer).unwrap();
    assert_eq!(board.threads.iter().map(|thread| thread.id.as_str()).collect::<Vec<_>>(), ["k1", "k3", "k2"], "a document's threads are not the diff's");
    assert_eq!((board.revision, board.to_send), (9, 3));
    assert_eq!(board.threads[0].file.as_deref(), Some("a.rs"));
    let none = Board::of(&Source::Joined("local/sj-1".into()), "", true, &json!({ "listed": false, "threads": [] }));
    assert_eq!(none, None, "the guest waits for the host's list");

    let on = |id: &str, file: &str, line: u32| {
        let mut one = thread(id, line);
        one["file"] = json!(file);
        one
    };
    let joined = json!({ "listed": true, "revision": 3, "threads": [on("k1", "f-a", 2), on("k2", "f-b", 9), on("k3", "f-b", 1)] });
    let mut board = Board::of(&Source::Joined("local/sj-1".into()), "", true, &joined).unwrap();
    board.sort_by_path(&[("f-a".to_owned(), "src/z.rs".to_owned()), ("f-b".to_owned(), "src/a.rs".to_owned())].into());
    assert_eq!(board.threads.iter().map(|thread| thread.id.as_str()).collect::<Vec<_>>(), ["k3", "k2", "k1"], "a guest's cards go by path, not by the host's ids");
}

#[test]
fn rows_read_as_lines_of_the_side_they_count_on() {
    let row = |side, line| DiffRow { side, line };
    assert_eq!(rows_label(row(DiffSide::Additions, 12), row(DiffSide::Additions, 12)), "L12");
    assert_eq!(rows_label(row(DiffSide::Additions, 12), row(DiffSide::Additions, 14)), "L12-14");
    assert_eq!(rows_label(row(DiffSide::Deletions, 7), row(DiffSide::Deletions, 9)), "old L7-9");
    assert_eq!(rows_label(row(DiffSide::Deletions, 7), row(DiffSide::Additions, 9)), "old L7 to L9");
}

#[test]
fn a_reason_of_a_newer_host_still_reads_as_not_sent() {
    assert_eq!(refused_send(Some("turned_down"), "Priya"), "Priya turned down your Send");
    assert_eq!(refused_send(Some("a later word"), "Priya"), "The comments were not sent");
}

#[gpui::test]
fn a_viewer_reads_the_threads_and_has_no_controls(cx: &mut TestAppContext) {
    let daemon = Daemon::with(vec![thread("k1", 7, "postal code", guest(2, "Alex"))]);
    let (view, cx) = open(cx, "sj-thr-viewer", &[], &daemon);
    assert!(drawn(cx, "share-thread-0"));
    for id in ["share-thread-reply-0", "share-thread-resolve-0", "share-comment-edit-0-0", "share-comment-delete-0-0", "share-threads-send"] {
        assert!(!drawn(cx, id), "{id}");
    }
    select(&view, cx);
    assert!(!drawn(cx, "share-thread-pick"));
    cx.simulate_keystrokes("c");
    draw(cx);
    assert!(!drawn(cx, "share-thread-composer"));
}

#[gpui::test]
fn a_participant_changes_only_what_is_their_own(cx: &mut TestAppContext) {
    let daemon = Daemon::with(vec![thread("k1", 7, "postal code", guest(2, "Sam")), thread("k2", 9, "street", guest(3, "Sam")), thread("k3", 10, "city", json!({ "kind": "host", "name": "Priya" }))]);
    let (_, cx) = open(cx, "sj-thr-own", &["comment"], &daemon);
    assert!(drawn(cx, "share-thread-resolve-0") && drawn(cx, "share-comment-edit-0-0") && drawn(cx, "share-comment-delete-0-0"));
    for id in ["share-thread-resolve-1", "share-comment-edit-1-0", "share-comment-delete-1-0", "share-thread-resolve-2", "share-comment-delete-2-0", "share-threads-send"] {
        assert!(!drawn(cx, id), "{id}: another person with the same name is another person");
    }
    assert!(drawn(cx, "share-thread-reply-1") && drawn(cx, "share-thread-reply-2"));
}

fn select(view: &Entity<DocumentsView>, cx: &mut VisualTestContext) {
    let reader = cx.debug_bounds("share-documents-reader").expect("the reader is drawn");
    let state = view.read_with(cx, |view, _| view.reader_for_test());
    let left = reader.left() + crate::markdown::reader::side_padding(reader.size.width, crate::settings::z(crate::markdown::reader::settings().width), crate::settings::z(28.0));
    let none = gpui::Modifiers::none();
    // Down the left edge of the text, to the first line of the body that selects something.
    for y in (60..400).step_by(10) {
        let from = gpui::point(left, reader.top() + gpui::px(y as f32));
        cx.simulate_mouse_move(from, None, none);
        cx.simulate_mouse_down(from, gpui::MouseButton::Left, none);
        draw(cx);
        let to = from + gpui::point(gpui::px(80.0), gpui::px(0.0));
        cx.simulate_mouse_move(to, gpui::MouseButton::Left, none);
        draw(cx);
        cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
        draw(cx);
        draw(cx);
        if !state.read_with(cx, |state, _| state.selected_text()).trim().is_empty() {
            return;
        }
    }
    panic!("the drags selected nothing");
}

#[gpui::test]
fn a_selection_becomes_a_comment_with_the_line_of_the_file_and_a_refusal_keeps_the_words(cx: &mut TestAppContext) {
    let daemon = Daemon::with(vec![]);
    let (view, cx) = open(cx, "sj-thr-new", &["comment"], &daemon);
    select(&view, cx);
    click(cx, "share-thread-pick");
    assert!(drawn(cx, "share-thread-composer"));
    *daemon.refuse.lock().unwrap() = Some("the document does not have these words".into());
    cx.simulate_input("Why so?");
    draw(cx);
    click(cx, "share-thread-save");
    let acts = daemon.acts();
    assert_eq!((acts.len(), acts[0]["act"].as_str(), acts[0]["document"].as_str(), acts[0]["text"].as_str()), (1, Some("start"), Some("d-1"), Some("Why so?")));
    let (quote, line) = (acts[0]["quote"].as_str().unwrap(), acts[0]["line"].as_u64().unwrap() as usize);
    assert!(BODY.lines().nth(line - 5).unwrap().contains(quote), "{quote:?} is on line {line} of a file whose text starts on line 5");
    assert!(drawn(cx, "share-thread-composer"), "it stays with its words");

    *daemon.refuse.lock().unwrap() = None;
    click(cx, "share-thread-save");
    assert_eq!(daemon.acts()[0]["text"], "Why so?");
    assert!(!drawn(cx, "share-thread-composer"));
}

#[gpui::test]
fn esc_closes_the_box_and_nothing_is_sent(cx: &mut TestAppContext) {
    let daemon = Daemon::with(vec![thread("k1", 7, "postal code", guest(2, "Sam"))]);
    let (_, cx) = open(cx, "sj-thr-esc", &["comment"], &daemon);
    click(cx, "share-thread-reply-0");
    assert!(drawn(cx, "share-thread-reply-editor-0"));
    cx.simulate_input("never mind");
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(!drawn(cx, "share-thread-reply-editor-0") && daemon.acts().is_empty());
}

#[gpui::test]
fn delete_asks_once_more_and_a_double_click_deletes_nothing(cx: &mut TestAppContext) {
    let daemon = Daemon::with(vec![thread("k1", 7, "postal code", guest(2, "Sam"))]);
    let (_, cx) = open(cx, "sj-thr-delete", &["comment"], &daemon);
    let at = cx.debug_bounds("share-comment-delete-0-0").unwrap().center();
    for _ in 0..2 {
        cx.simulate_click(at, Default::default());
        draw(cx);
    }
    assert!(daemon.acts().is_empty());
    if drawn(cx, "share-comment-delete-0-0") {
        click(cx, "share-comment-delete-0-0");
    }
    click(cx, "share-comment-delete-yes-0-0");
    assert_eq!(daemon.acts(), [json!({ "act": "delete", "thread": "k1", "comment": "c1", "joined": "local/sj-thr-delete", "document": "d-1" })]);
}

#[gpui::test]
fn a_reply_keeps_its_words_when_the_thread_is_deleted_meanwhile(cx: &mut TestAppContext) {
    let daemon = Daemon::with(vec![thread("k1", 7, "postal code", guest(3, "Mia"))]);
    let (view, cx) = open(cx, "sj-thr-orphan", &["comment"], &daemon);
    click(cx, "share-thread-reply-0");
    cx.simulate_input("half a thought");
    daemon.threads.lock().unwrap().clear();
    news("sj-thr-orphan", &view, cx);
    assert!(drawn(cx, "share-thread-orphan") && !drawn(cx, "share-thread-0"));
    let text = view.read_with(cx, |view, cx| view.threads_for_test().read(cx).composer.as_ref().unwrap().input.read(cx).value().to_string());
    assert_eq!(text, "half a thought");
}

#[gpui::test]
fn an_editor_sends_what_they_saw_once_and_not_while_it_waits(cx: &mut TestAppContext) {
    let sent = json!({ "id": "k2", "quote": "city", "line": 10, "sent": true, "by": guest(3, "Mia"), "comments": [] });
    let daemon = Daemon::with(vec![thread("k1", 7, "postal code", guest(2, "Sam")), sent]);
    let (view, cx) = open(cx, "sj-thr-send", &["comment", "send_threads"], &daemon);
    assert_eq!(view.read_with(cx, |view, cx| view.threads_for_test().read(cx).board.as_ref().unwrap().to_send), 1);
    click(cx, "share-threads-send");
    assert_eq!(daemon.acts(), [json!({ "act": "send", "seen": 7, "joined": "local/sj-thr-send", "document": "d-1" })]);
    *daemon.send.lock().unwrap() = Some(json!({ "state": "waiting" }));
    news("sj-thr-send", &view, cx);
    click(cx, "share-threads-send");
    assert!(daemon.acts().is_empty(), "one Send waits for the host");
    *daemon.send.lock().unwrap() = Some(json!({ "state": "refused", "why": "turned_down" }));
    news("sj-thr-send", &view, cx);
    click(cx, "share-threads-send");
    assert_eq!(daemon.acts().len(), 1);
}

#[gpui::test]
fn without_the_link_the_controls_stay_and_do_nothing(cx: &mut TestAppContext) {
    let daemon = Daemon::with(vec![thread("k1", 7, "postal code", guest(2, "Sam"))]);
    let (view, cx) = open(cx, "sj-thr-link", &["comment", "send_threads"], &daemon);
    joined("sj-thr-link", "offline", &["comment", "send_threads"]);
    news("sj-thr-link", &view, cx);
    for id in ["share-thread-reply-0", "share-thread-resolve-0", "share-threads-send"] {
        click(cx, id);
    }
    assert!(!drawn(cx, "share-thread-reply-editor-0") && daemon.acts().is_empty());
}

#[gpui::test]
fn the_words_of_an_open_thread_are_marked_and_a_resolved_one_only_when_picked(cx: &mut TestAppContext) {
    let mut resolved = thread("k2", 10, "A city", guest(3, "Mia"));
    resolved["resolved_by"] = json!({ "kind": "host", "name": "Priya" });
    let mut outdated = thread("k3", 12, "The form", guest(3, "Mia"));
    outdated["outdated"] = json!(true);
    let daemon = Daemon::with(vec![thread("k1", 7, "the postal code", guest(3, "Mia")), resolved, outdated]);
    let (view, cx) = open(cx, "sj-thr-marks", &[], &daemon);
    let marked = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let rendered = view.reader_for_test().read(cx).rendered_text();
            let marks = view.threads_for_test().read(cx).marks(&rendered);
            marks.into_iter().map(|(at, active)| (rendered.as_str()[at].to_owned(), active)).collect::<Vec<_>>()
        })
    };
    assert_eq!(marked(cx), [("the postal code".to_owned(), false)]);
    click(cx, "share-thread-1");
    assert_eq!(marked(cx), [("the postal code".to_owned(), false), ("A city".to_owned(), true)]);
}

#[gpui::test]
fn a_host_from_before_threads_leaves_no_place_for_them(cx: &mut TestAppContext) {
    let daemon = Daemon::with(vec![]);
    let (_, cx) = open(cx, "sj-thr-old", OLD_HOST, &daemon);
    assert!(drawn(cx, "share-documents-reader"));
    for id in ["share-threads", "share-threads-toggle", "share-threads-send"] {
        assert!(!drawn(cx, id), "{id}");
    }
}

#[gpui::test]
fn a_reply_keeps_its_place_while_the_list_comes_again(cx: &mut TestAppContext) {
    let daemon = Daemon::with(vec![thread("k1", 7, "postal code", guest(3, "Mia"))]);
    let (view, cx) = open(cx, "sj-thr-relist", &["comment"], &daemon);
    click(cx, "share-thread-reply-0");
    *daemon.unlisted.lock().unwrap() = true;
    news("sj-thr-relist", &view, cx);
    assert!(drawn(cx, "share-thread-reply-editor-0") && !drawn(cx, "share-thread-orphan"));
}

#[gpui::test]
fn a_long_thread_draws_its_first_and_newest_comments_until_asked(cx: &mut TestAppContext) {
    let mut long = thread("k1", 7, "postal code", guest(3, "Mia"));
    long["comments"] = (1..=200).map(|n| json!({ "id": format!("c{n}"), "by": guest(2, "Alex"), "text": "x", "at": 1 })).collect();
    let daemon = Daemon::with(vec![long]);
    let (_, cx) = open(cx, "sj-thr-long", &["comment"], &daemon);
    let shown = |cx: &mut VisualTestContext| ["share-comment-delete-0-0", "share-comment-delete-0-1", "share-comment-delete-0-194", "share-comment-delete-0-195"].map(|id| drawn(cx, id));
    assert_eq!(shown(cx), [true, false, false, true]);
    click(cx, "share-thread-earlier-0");
    assert_eq!(shown(cx), [true; 4]);
}

#[gpui::test]
fn a_theme_switch_recolors_the_marks(cx: &mut TestAppContext) {
    let daemon = Daemon::with(vec![thread("k1", 7, "postal code", guest(3, "Mia"))]);
    let (view, cx) = open(cx, "sj-thr-theme", &[], &daemon);
    let color = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.mark_color_for_test());
    let before = color(cx);
    let original = crate::settings::get();
    let other = if original.theme == "hive-light" { "hive" } else { "hive-light" }.to_owned();
    crate::settings::set(crate::settings::Settings { theme: other, ..(*original).clone() });
    let theirs = crate::settings::color("comment_mark");
    cx.update(|window, _| window.refresh());
    draw(cx);
    let after = color(cx);
    crate::settings::set((*original).clone());
    assert!(before.is_some() && before != after && after == Some(theirs), "{before:?} {after:?}");
}

#[gpui::test]
fn in_a_narrow_pane_the_column_covers_the_text_only_while_asked_for(cx: &mut TestAppContext) {
    let daemon = Daemon::with(vec![thread("k1", 7, "postal code", guest(3, "Mia"))]);
    let (_, cx) = open(cx, "sj-thr-narrow", &[], &daemon);
    let reader = |cx: &mut VisualTestContext| cx.debug_bounds("share-documents-reader").expect("the reader is drawn").size.width;
    assert!(drawn(cx, "share-threads"));
    let resize = |cx: &mut VisualTestContext, width: f32| {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(700.0)));
        draw(cx);
        draw(cx);
    };
    resize(cx, 640.0);
    assert!(!drawn(cx, "share-threads"), "the text has the room");
    let room = reader(cx);
    click(cx, "share-threads-toggle");
    assert!(drawn(cx, "share-threads") && reader(cx) == room, "the text under it does not move");
    click(cx, "share-thread-0");
    assert!(!drawn(cx, "share-threads"), "a card shows its words");
    resize(cx, 1_200.0);
    assert!(drawn(cx, "share-threads"), "the choice for a wide pane is kept");
}
