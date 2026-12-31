//! A share's Diff pane: the session's diff with the share's threads beside it in place of the review.

use std::sync::{Arc, Mutex};

use gpui::{
    AppContext as _, Context, Entity, IntoElement, ListOffset, ParentElement as _, Render, ScrollDelta, ScrollWheelEvent, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
};
use ktrlr_proto::RpcError;
use serde_json::{Value, json};

use super::DiffView;
use super::data::{ChangedFile, Changes, DiffSource, FileDiff, Hunk, Row, RowKind, Side, Target};
use super::stream::Item;
use crate::daemon;
use crate::sessions::calls::SessionCalls;
use crate::sharing::diff::SharedDiffSource;
use crate::sharing::threads::Source;

/// The share's daemon: the threads it answers, and every change asked of it.
#[derive(Default)]
struct Calls {
    threads: Mutex<Value>,
    acts: Mutex<Vec<(String, Value)>>,
}

impl SessionCalls for Calls {
    fn risk(&self, _: &str) -> Result<crate::session_risk::Risk, String> {
        Err("not a session".to_owned())
    }

    fn lifecycle(&self, command: &str, params: Value) -> Result<Value, RpcError> {
        match command {
            "share.threads" | "share.joined_threads" => Ok(self.threads.lock().unwrap().clone()),
            _ => {
                self.acts.lock().unwrap().push((command.to_owned(), params));
                Ok(json!({}))
            }
        }
    }
}

const FORM: &str = "src/form.rs";

fn rows() -> Vec<Value> {
    vec![
        json!({ "kind": "context", "old": 1, "new": 1, "text": "fn form() {" }),
        json!({ "kind": "deletion", "old": 2, "new": 0, "text": "    let zip = 0;" }),
        json!({ "kind": "addition", "old": 0, "new": 2, "text": "    let postal_code = 0;" }),
        json!({ "kind": "context", "old": 3, "new": 3, "text": "}" }),
    ]
}

/// A guest's source over a guest daemon that holds the host's list and the rows of src/form.rs.
fn guest_source() -> (Arc<SharedDiffSource>, Arc<Mutex<Vec<(String, Value)>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let call = Arc::new(move |method: &str, params: Value| {
        seen.lock().unwrap().push((method.to_owned(), params));
        match method {
            "share.joined_diff" => Ok(json!({ "listed": true, "files": [{ "id": "f1", "path": FORM, "status": "modified", "additions": 1, "deletions": 1 }] })),
            "share.joined_diff_files" => Ok(json!({ "files": [{ "id": "f1", "state": "text", "version": "v7", "revision": 1, "hunks": [{ "header": "@@ -1,3 +1,3 @@", "rows": rows() }] }] })),
            other => Err(format!("{other} is no call of the pane")),
        }
    });
    (Arc::new(SharedDiffSource::with_calls("local/sj-dv".into(), call)), asked)
}

/// The host's own diff, as `diff.changes` and `diff.files` answer it.
struct HostDiff;

impl DiffSource for HostDiff {
    fn changes(&self, _: &str, _: &Target) -> Result<Changes, String> {
        Ok(Changes { files: vec![ChangedFile { path: FORM.into(), status: "modified".into(), additions: 1, deletions: 1, ..ChangedFile::default() }], ..Changes::default() })
    }
    fn files(&self, _: &str, _: &Target, paths: &[String]) -> Result<Vec<FileDiff>, String> {
        let row = |kind, old_line, new_line, text: &str| Row { kind, old_line, new_line, text: text.into() };
        let rows = vec![
            row(RowKind::Context, 1, 1, "fn form() {"),
            row(RowKind::Deletion, 2, 0, "    let zip = 0;"),
            row(RowKind::Addition, 0, 2, "    let postal_code = 0;"),
            row(RowKind::Context, 3, 3, "}"),
        ];
        Ok(paths
            .iter()
            .map(|path| FileDiff { path: path.clone(), state: "text".into(), version: "v7".into(), hunks: vec![Hunk { header: "@@ -1,3 +1,3 @@".into(), rows: rows.clone() }], error: None })
            .collect())
    }
    fn context(&self, _: &str, _: &Target, _: &str, _: u32, _: u32) -> Result<Vec<Row>, String> {
        Ok(Vec::new())
    }
    fn branches(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn viewed(&self, _: &str) -> Result<super::data::ViewedMarks, String> {
        Ok(Default::default())
    }
    fn set_viewed(&self, _: &str, _: &str, _: &str, _: bool) -> Result<super::data::ViewedMarks, String> {
        Ok(Default::default())
    }
    fn state(&self, _: &str) -> Result<super::data::ReviewState, super::data::ReadFailure> {
        panic!("a share's pane reads no review")
    }
    fn dismiss(&self, _: &str, _: super::data::Dismiss) -> Result<super::data::ReviewState, String> {
        panic!("a share's pane writes no review")
    }
    fn clear_description(&self, _: &str) -> Result<super::data::ReviewState, String> {
        panic!("a share's pane writes no review")
    }
    fn seen(&self, _: &str) -> Result<super::data::ReviewState, String> {
        panic!("a share's pane writes no review")
    }
    fn comment(&self, _: &str, _: &Target, _: super::data::CommentWrite) -> Result<super::data::ReviewState, String> {
        panic!("a share's pane writes no review")
    }
    fn uncomment(&self, _: &str, _: &str) -> Result<super::data::ReviewState, String> {
        panic!("a share's pane writes no review")
    }
    fn send(&self, _: &str, _: super::data::SendRequest) -> Result<super::data::Sent, super::data::SendError> {
        panic!("a share's pane writes no review")
    }
    fn send_targets(&self, _: &str) -> super::data::SendTargets {
        super::data::SendTargets::default()
    }
    fn pull(&self, _: &str) -> Option<super::data::SessionPull> {
        None
    }
    fn publish(&self, _: &str, _: super::data::PublishRequest) -> Result<super::data::Published, super::data::PublishError> {
        panic!("a share's pane writes no review")
    }
}

struct Host(Entity<DiffView>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn open(cx: &mut TestAppContext, make: impl FnOnce(&mut Window, &mut Context<DiffView>) -> DiffView + 'static) -> (Entity<DiffView>, &mut VisualTestContext) {
    cx.update(gpui_base::init);
    cx.update(ktrlr_shell::init);
    let (host, cx) = cx.add_window_view(|window, cx| Host(cx.new(|cx| make(window, cx))));
    cx.simulate_resize(gpui::size(gpui::px(1_400.0), gpui::px(900.0)));
    draw(cx);
    let view = cx.read(|cx| host.read(cx).0.clone());
    view.update(cx, |view, cx| view.refresh(cx));
    draw(cx);
    draw(cx);
    (view, cx)
}

fn joined(id: &str) {
    let view = json!({ "id": id, "machine": "local", "state": "live", "host": "Priya", "agent": "claude", "parts": ["agent", "diff"], "created_at": 1, "you": 2,
        "can": ["propose", "comment", "send_threads", "read_threads"] });
    daemon::apply_joined_for_test("local", view);
}

fn thread_on_rows(file: &str) -> Value {
    json!({ "id": "k1", "revision": 2, "quote": "+    let postal_code = 0;\n }", "line": 2, "file": file,
        "span": { "start": { "side": "new", "line": 2 }, "end": { "side": "new", "line": 3 } },
        "by": { "kind": "guest", "guest": 3, "name": "Sam" }, "comments": [{ "id": "c1", "by": { "kind": "guest", "guest": 3, "name": "Sam" }, "text": "why rename?", "at": 1 }] })
}

fn tint(view: &Entity<DiffView>, cx: &mut VisualTestContext, r: usize) -> Option<bool> {
    draw(cx);
    cx.read(|cx| view.read(cx).thread_tint(FORM, 0, r))
}

#[gpui::test]
fn a_guest_reads_the_hosts_rows_by_id_and_a_drag_over_them_starts_a_share_thread_not_a_review_comment(cx: &mut TestAppContext) {
    joined("sj-dv");
    let calls = Arc::new(Calls::default());
    *calls.threads.lock().unwrap() = json!({ "listed": true, "revision": 2, "threads": [thread_on_rows("f1")] });
    let (source, asked) = guest_source();
    let daemon_calls: Arc<dyn SessionCalls> = calls.clone();
    let (view, cx) = open(cx, move |window, cx| DiffView::shared("local/sj-dv".into(), source.clone(), Source::Joined("local/sj-dv".into()), daemon_calls, Some(source), window, cx));
    assert!(asked.lock().unwrap().iter().any(|(method, params)| method == "share.joined_diff_files" && params["files"] == json!(["f1"])), "the rows are asked for by the host's id");
    cx.read(|cx| {
        let view = view.read(cx);
        assert!(view.items.contains(&Item::Row(0, 0, 2)), "{:?}", view.items);
        assert!(!view.items.iter().any(|item| matches!(item, Item::Expand(..))), "a guest gets the hunks and no more lines");
    });
    assert!(cx.debug_bounds("share-threads").is_some(), "the share's threads sit beside the diff");
    cx.read(|cx| {
        let labels = format!("{:?}", view.read(cx).file_menu_entries(0));
        assert!(labels.contains("Copy file name") && labels.contains("Copy relative path"), "{labels}");
        assert!(!labels.contains("Copy path"), "a guest gets no path of the host's disk: {labels}");
    });
    assert!(cx.debug_bounds("diff-send").is_none() && cx.debug_bounds("diff-file-menu-0").is_none() && cx.debug_bounds("diff-overview-row").is_none(), "no review controls");
    assert_eq!((tint(&view, cx, 1), tint(&view, cx, 2), tint(&view, cx, 3)), (None, Some(false), Some(false)), "the thread's rows, found by the host's id of the file, are tinted");

    view.update_in(cx, |v, window, cx| {
        v.drag_start(FORM, (Side::Deletions, 2), window, cx);
        v.drag_end(window, cx);
    });
    draw(cx);
    cx.read(|cx| assert!(view.read(cx).composer.is_none(), "no review box opens"));
    assert!(cx.debug_bounds("share-thread-new").is_some(), "the column's box for a new thread opens");
    cx.simulate_input("was zip wrong?");
    draw(cx);
    let save = cx.debug_bounds("share-thread-save").unwrap().center();
    cx.simulate_click(save, Default::default());
    draw(cx);
    let acts = std::mem::take(&mut *calls.acts.lock().unwrap());
    assert_eq!(acts.len(), 1, "{acts:?}");
    assert_eq!(
        acts[0],
        (
            "share.joined_thread".to_owned(),
            json!({ "joined": "local/sj-dv", "act": "start_diff", "file": "f1", "diff_version": "v7", "start": { "side": "old", "line": 2 }, "end": { "side": "old", "line": 2 }, "text": "was zip wrong?" })
        )
    );
}

#[gpui::test]
fn a_card_on_the_diff_names_its_file_and_rows_and_a_click_takes_the_stream_there(cx: &mut TestAppContext) {
    joined("sj-dv-card");
    let calls = Arc::new(Calls::default());
    *calls.threads.lock().unwrap() = json!({ "listed": true, "revision": 2, "threads": [thread_on_rows("f1")] });
    let (source, _) = guest_source();
    let daemon_calls: Arc<dyn SessionCalls> = calls.clone();
    let (view, cx) = open(cx, move |window, cx| DiffView::shared("local/sj-dv-card".into(), source.clone(), Source::Joined("local/sj-dv-card".into()), daemon_calls, Some(source), window, cx));
    let shown = Arc::new(Mutex::new(Vec::new()));
    let threads = cx.read(|cx| view.read(cx).share_threads().unwrap());
    let seen = shown.clone();
    cx.update(|_, cx| cx.subscribe(&threads, move |_, event: &crate::sharing::threads::ThreadsEvent, _| seen.lock().unwrap().push(event.clone())).detach());
    let card = cx.debug_bounds("share-thread-0").expect("the card is drawn").center();
    cx.simulate_click(card, Default::default());
    draw(cx);
    let row = crate::sharing::threads::DiffRow { side: Side::Additions, line: 2 };
    assert_eq!(*shown.lock().unwrap(), [crate::sharing::threads::ThreadsEvent::ShowRow { path: FORM.into(), row }], "the card takes the stream to its first row");
    cx.read(|cx| assert_eq!(view.read(cx).row_item(0, (Side::Additions, 2)), Some(4), "header, hunk, then rows: new line 2 is the third row"));
    assert_eq!(tint(&view, cx, 2), Some(true), "the clicked thread's rows take the stronger mark");

    view.update(cx, |v, cx| {
        let read = v.loaded.remove(FORM).unwrap();
        v.rebuild(cx);
        v.show_row(FORM, (Side::Additions, 2), cx);
        assert!(v.row_pending.is_some(), "a file not read yet keeps the row to go to");
        v.loaded.insert(FORM.into(), read);
        v.rebuild(cx);
        assert_eq!(v.row_pending, None);
        assert_eq!(v.list.logical_scroll_top().item_ix, 2, "once the rows came, the stream goes to the row, two items above it in view");
    });

    let read = view.update(cx, |v, cx| {
        let read = v.loaded.remove(FORM).unwrap();
        v.rebuild(cx);
        v.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.0) });
        v.show_row(FORM, (Side::Additions, 2), cx);
        read
    });
    draw(cx);
    let stream = cx.debug_bounds("diff-file-0").expect("the file's header is in the stream").center();
    cx.simulate_event(ScrollWheelEvent { position: stream, delta: ScrollDelta::Pixels(point(px(0.0), px(-40.0))), ..Default::default() });
    view.update(cx, |v, cx| {
        assert_eq!(v.row_pending, None, "the person's own scroll drops the row a card asked for");
        let top = v.list.logical_scroll_top();
        v.loaded.insert(FORM.into(), read);
        v.rebuild(cx);
        assert_eq!(v.list.logical_scroll_top().item_ix, top.item_ix, "the read that comes later does not move the stream");
    });
}

#[gpui::test]
fn the_host_comments_on_its_own_diff_by_path_with_the_version_it_read(cx: &mut TestAppContext) {
    daemon::apply_share_for_test(json!({ "id": "sh-dv", "machine": "local", "session": "s-1", "agent": "claude", "state": "active", "diff": true }));
    let calls = Arc::new(Calls::default());
    *calls.threads.lock().unwrap() = json!({ "documents": [{ "document": FORM, "diff": true, "revision": 2, "to_send": 1, "threads": [thread_on_rows(FORM)] }] });
    let daemon_calls: Arc<dyn SessionCalls> = calls.clone();
    let (view, cx) = open(cx, move |window, cx| DiffView::shared("s-1".into(), Arc::new(HostDiff), Source::Hosted("local/sh-dv".into()), daemon_calls, None, window, cx));
    assert_eq!(tint(&view, cx, 2), Some(false));
    assert!(cx.debug_bounds("diff-base").is_none(), "the diff is the branch's and nothing switches it");
    view.update_in(cx, |v, window, cx| {
        v.drag_start(FORM, (Side::Additions, 2), window, cx);
        v.drag_over(FORM, (Side::Additions, 3), cx);
        v.drag_end(window, cx);
    });
    draw(cx);
    cx.simulate_input("rename the field too");
    draw(cx);
    let save = cx.debug_bounds("share-thread-save").unwrap().center();
    cx.simulate_click(save, Default::default());
    draw(cx);
    let acts = std::mem::take(&mut *calls.acts.lock().unwrap());
    assert_eq!(
        acts,
        [(
            "share.comment".to_owned(),
            json!({ "share": "local/sh-dv", "document": FORM, "diff": true, "diff_version": "v7", "start": { "side": "new", "line": 2 }, "end": { "side": "new", "line": 3 }, "text": "rename the field too" })
        )]
    );
    let send = cx.debug_bounds("share-threads-send").expect("Send is in the bar").center();
    cx.simulate_click(send, Default::default());
    draw(cx);
    let acts = std::mem::take(&mut *calls.acts.lock().unwrap());
    assert_eq!(acts, [("share.send_threads".to_owned(), json!({ "share": "local/sh-dv", "diff": true, "seen": 2 }))], "one Send takes the threads of the whole diff");
}

#[derive(Default)]
struct Asked(Mutex<Vec<String>>);

impl SessionCalls for Asked {
    fn risk(&self, _: &str) -> Result<crate::session_risk::Risk, String> {
        Err("not a session".to_owned())
    }

    fn lifecycle(&self, command: &str, _: Value) -> Result<Value, RpcError> {
        self.0.lock().unwrap().push(command.to_owned());
        Ok(json!({}))
    }
}

struct Tab {
    view: Entity<DiffView>,
    shown: bool,
}

impl Render for Tab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.shown.then(|| self.view.clone()))
    }
}

#[gpui::test]
fn a_share_pane_reads_its_threads_once_it_is_drawn(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let calls = Arc::new(Asked::default());
    let asked = calls.clone();
    let (tab, cx) =
        cx.add_window_view(move |window, cx| Tab { view: cx.new(|cx| DiffView::shared("s-1".into(), Arc::new(HostDiff), Source::Hosted("sh-hidden".into()), asked, None, window, cx)), shown: false });
    cx.run_until_parked();
    assert_eq!(*calls.0.lock().unwrap(), Vec::<String>::new(), "nobody has seen the pane");
    tab.update(cx, |tab, cx| {
        tab.shown = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    assert!(calls.0.lock().unwrap().iter().any(|call| call == "share.threads"));
}
