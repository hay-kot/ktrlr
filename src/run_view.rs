//! A run as a pane (`{ "view": "run", "props": { "run": id } }`), after Hive
//! Desktop's action run detail: the title and status, a meta line, the error
//! above the log, and the log as numbered lines with their time. ktrlr runs
//! have steps, so the lines sit in one section per step. It reads the run
//! state `daemon.rs` keeps from the `runs` topic, catches up with `run.logs`
//! for what came before it opened or while the stream was away, and acts through the window's commands
//! (`run.cancel`, `run.retry`), which the window runs for it.

use crate::ui::tokens;
use std::collections::HashMap;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use ktrlr_proto::RpcError;
use serde_json::{Value, json};

use crate::daemon;
use crate::settings::{self, color as c, z};
use crate::status::RunStatus;
use crate::ui::mono;
use crate::ui::{self, Icon, Tone, sidebar_icons, time};

pub const VIEW: &str = "run";

/// Lines drawn per step: the newest. Copy log still copies every line held.
const SHOWN_LINES: usize = 1000;
/// `run.logs` pages have at most this many lines.
const PAGE: usize = 1000;

/// What the view asks the window to do: the window owns the daemon calls.
pub enum RunViewEvent {
    Cancel,
    Retry,
}

/// How the view asks the daemon: `daemon::call`, or a test's answers.
type Call = Arc<dyn Fn(&str, Value) -> Result<Value, RpcError> + Send + Sync>;

impl EventEmitter<RunViewEvent> for RunView {}

pub struct RunView {
    run_id: String,
    /// Steps the person opened or closed, over their default (running and failed are open).
    opened: HashMap<u32, bool>,
    scroll: ScrollHandle,
    /// The log follows its end while the person is at the end.
    follow: bool,
    /// The run was not found, or the daemon did not answer.
    error: Option<String>,
    copied: bool,
    call: Call,
    /// A catch-up is on its way.
    reading: bool,
    /// The stream's gap count (`Runs::gaps`) the last whole catch-up covers.
    read_at: u64,
    _viewed: daemon::ViewedRun,
    _watch: Task<()>,
}

pub fn text<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

pub fn text_owned(item: &Value, key: &str) -> String {
    text(item, key).to_owned()
}

/// A step starts open when it is running or failed.
fn open_by_default(status: &str) -> bool {
    matches!(status, "running" | "queued" | "failed")
}

/// The words on the status badge, and its tone.
pub fn badge(status: &str) -> (&'static str, Tone) {
    RunStatus::parse(status).map_or(("Unknown", Tone::Neutral), |s| (s.label(), s.tone()))
}

/// `kind · machine · started HH:MM:SS · duration`
pub fn meta_line(run: &Value) -> String {
    let mut parts = vec![text(run, "kind").to_owned(), text(run, "machine").to_owned()];
    if let Some(started) = run["started_at"].as_str().or_else(|| run["created_at"].as_str()) {
        parts.push(format!("started {}", time::clock(started)));
        if let Some(took) = time::elapsed(started, run["ended_at"].as_str()) {
            parts.push(took);
        }
    }
    parts.retain(|p| !p.is_empty());
    parts.join(" \u{b7} ")
}

/// Every line as text, as Copy log puts it on the clipboard.
pub fn log_text(lines: &[Value]) -> String {
    lines.iter().map(|l| format!("{} {}", time::clock(text(l, "at")), text(l, "text"))).collect::<Vec<_>>().join("\n")
}

impl RunView {
    pub fn new(run_id: String, cx: &mut Context<Self>) -> Self {
        let mut view = Self::with_call(run_id, Arc::new(daemon::call), cx);
        // A window test seeds the state it wants, and there is no daemon to ask.
        if !cfg!(test) {
            view.catch_up(cx);
        }
        view
    }

    fn with_call(run_id: String, call: Call, cx: &mut Context<Self>) -> Self {
        RunView {
            _viewed: daemon::view_run(&run_id),
            run_id,
            opened: HashMap::new(),
            scroll: ScrollHandle::new(),
            follow: true,
            error: None,
            copied: false,
            call,
            reading: false,
            read_at: daemon::with_runs(|r| r.gaps()),
            _watch: daemon::watch_view(cx, Self::on_news),
        }
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Reads what the stream did not bring: the run itself when it is not held, then the lines after the last one held, or all of them
    /// when earlier ones may be missing. Events that arrive meanwhile merge by line id, so nothing doubles.
    fn catch_up(&mut self, cx: &mut Context<Self>) {
        self.reading = true;
        let (id, call) = (self.run_id.clone(), self.call.clone());
        cx.spawn(async move |this, cx| {
            let read = async {
                loop {
                    let (gaps, known, after) = daemon::with_runs(|r| (r.gaps(), r.has_detail(&id), r.catch_up_after(&id)));
                    let ask = |method: &'static str, params: Value| {
                        let call = call.clone();
                        cx.background_executor().spawn(async move { call(method, params) })
                    };
                    if !known {
                        let detail = ask("run.show", json!({ "run": id })).await?;
                        daemon::update_runs(|r| r.insert_shown(&id, gaps, detail));
                    }
                    let page = ask("run.logs", json!({ "run": id, "after": after, "limit": PAGE })).await?;
                    let mut more = false;
                    daemon::update_runs(|r| more = r.merge_page(&id, after, gaps, &page));
                    // A closed view needs no more pages.
                    if !more || this.upgrade().is_none() {
                        return Ok::<u64, RpcError>(gaps);
                    }
                }
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                this.reading = false;
                match read {
                    Ok(gaps) => {
                        this.read_at = gaps;
                        this.error = None;
                        // A gap that opened while this read ran is not covered by it, and its own news came while `reading` was set.
                        // Only a whole read chains: a failed one waits for news, or a daemon that keeps failing gets a call loop.
                        if this.read_again() {
                            this.catch_up(cx);
                        }
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_news(&mut self, cx: &mut Context<Self>) {
        if self.read_again() {
            self.catch_up(cx);
        }
        cx.notify();
    }

    /// A view restored with the window reads before the daemon answers: a failed catch-up tries again on any news,
    /// which the daemon's answer to the app's connect is. A gap in the stream (a snapshot, a forgotten machine) also reads again: the
    /// view then lacks the lines written meanwhile, and no event brings them. One catch-up runs at a time.
    fn read_again(&self) -> bool {
        !self.reading && (self.error.is_some() || daemon::with_runs(|r| r.gaps()) != self.read_at)
    }

    fn toggle(&mut self, step: u32, open: bool, cx: &mut Context<Self>) {
        self.opened.insert(step, !open);
        cx.notify();
    }

    fn step_header(&self, step: &Value, open: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let idx = step["idx"].as_u64().unwrap_or(0) as u32;
        let status = text(step, "status");
        let took = step["started_at"].as_str().and_then(|s| time::elapsed(s, step["ended_at"].as_str()));
        div()
            .id(SharedString::from(format!("run-step-{idx}")))
            .debug_selector(move || format!("run-step-{idx}"))
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(32.0))
            .px(z(20.0))
            .cursor_pointer()
            .hover(|s| s.bg(c("hover")))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(idx, open, cx)))
            .child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, 12.0, c("dim")))
            .child(step_status_icon(status))
            .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::MEDIUM).child(text(step, "title").to_owned()))
            .when_some(took, |d, took| d.child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(took)))
    }

    fn lines_of_step(&self, step: u32, numbered: &[(usize, Value)]) -> impl IntoElement {
        let own: Vec<&(usize, Value)> = numbered.iter().filter(|(_, l)| l["step"].as_u64() == Some(u64::from(step))).collect();
        let hidden = own.len().saturating_sub(SHOWN_LINES);
        div()
            .flex()
            .flex_col()
            .pb(z(6.0))
            .when(hidden > 0, |d| {
                d.child(div().px(z(20.0)).py(z(4.0)).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(format!("{hidden} earlier lines are not drawn. Copy log has all of them.")))
            })
            .children(own.into_iter().skip(hidden).map(|(n, line)| log_line(*n, line)))
    }
}

pub fn step_status_icon(status: &str) -> AnyElement {
    let status = RunStatus::parse(status).unwrap_or(RunStatus::Queued);
    let (size, color) = (sidebar_icons::ROW_ICON, c(status.token()));
    match status {
        RunStatus::Running => ui::status_mark::spinner(size, color).into_any_element(),
        RunStatus::Succeeded => ui::icon(Icon::StatusDone, size, color).into_any_element(),
        RunStatus::Failed | RunStatus::Cancelled => ui::icon(Icon::StatusCancelled, size, color).into_any_element(),
        RunStatus::Queued => ui::icon(Icon::StatusOpen, size, color).into_any_element(),
    }
}

/// One log line: its number in the run, its time, its text. stderr reads in a
/// muted red, and what the daemon wrote itself is dim.
fn log_line(number: usize, line: &Value) -> impl IntoElement {
    let stream = text(line, "stream");
    let tone = match stream {
        "stderr" => ui::danger().opacity(0.85),
        "system" => c("dim"),
        _ => c("foreground"),
    };
    let id = line["id"].as_i64().unwrap_or_default();
    div()
        .debug_selector(move || format!("run-line-{id}"))
        .flex()
        .gap(z(12.0))
        .px(z(20.0))
        .py(z(1.0))
        .font_family(mono())
        .text_size(z(tokens::text::BODY))
        .when(stream == "stderr", |d| d.bg(ui::danger().opacity(0.06)))
        .child(div().flex_none().w(z(36.0)).text_right().text_color(c("dim")).child(number.to_string()))
        .child(div().flex_none().text_color(c("dim")).child(time::clock(text(line, "at"))))
        .child(div().flex_1().min_w_0().text_color(tone).whitespace_normal().child(text(line, "text").to_owned()))
}

fn action(id: &'static str, label: &'static str, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .h(z(28.0))
        .px(z(11.0))
        .rounded(z(tokens::radius::CONTROL))
        .border_1()
        .border_color(c("border"))
        .text_size(z(tokens::text::BODY))
        .text_color(c("foreground"))
        .when(!enabled, |d| d.opacity(tokens::fade::DISABLED).cursor(CursorStyle::OperationNotAllowed))
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(c("hover"))))
        .child(label)
}

impl Render for RunView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = div().id("run-view").size_full().flex().flex_col().bg(c("surface")).text_color(c("foreground")).font_family(settings::get().ui_font_family.clone());
        let found = daemon::with_runs(|r| r.run(&self.run_id).cloned().zip(Some((r.steps(&self.run_id).to_vec(), r.lines_of(&self.run_id)))));
        let Some((run, (steps, lines))) = found else {
            let load: ui::Load<()> = self.error.clone().map_or(ui::Load::Loading, |e| ui::Load::Failed(e.into()));
            return base.children(ui::load_note("run-note", &load, |_| false, "", ui::Place::Pane)).into_any_element();
        };
        let status = text(&run, "status").to_owned();
        let running = matches!(status.as_str(), "running" | "queued");
        let (label, tone) = badge(&status);
        let numbered: Vec<(usize, Value)> = lines.iter().cloned().enumerate().map(|(i, l)| (i + 1, l)).collect();
        let headline = run["error"].as_str().filter(|e| !e.is_empty() && status == "failed").map(str::to_owned);

        let offset = self.scroll.offset().y;
        let max = self.scroll.max_offset().y;
        self.follow = max <= px(0.0) || -offset >= max - px(8.0);
        if self.follow && running {
            self.scroll.set_offset(point(px(0.0), -max));
        }

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(10.0))
            .px(z(20.0))
            .h(z(ui::shell::BAR))
            .border_b_1()
            .border_color(c("border"))
            .child(div().min_w_0().truncate().text_size(z(tokens::text::TITLE)).font_weight(FontWeight::SEMIBOLD).child(text(&run, "title").to_owned()))
            .child(ui::chip(label, None, tone))
            .child(div().flex_1())
            .child({
                let copy = log_text(&lines);
                action("run-copy", if self.copied { "Copied" } else { "Copy log" }, !lines.is_empty()).when(!lines.is_empty(), |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        this.copied = true;
                        cx.notify();
                    }))
                })
            })
            .child({ action("run-cancel", "Cancel", running).when(running, |d| d.on_click(cx.listener(|_, _, _, cx| cx.emit(RunViewEvent::Cancel)))) })
            .child({
                let failed = status == "failed";
                action("run-retry", "Retry", failed).when(failed, |d| d.on_click(cx.listener(|_, _, _, cx| cx.emit(RunViewEvent::Retry))))
            });
        let meta = div().flex_none().px(z(20.0)).pt(z(10.0)).text_size(z(tokens::text::BODY)).text_color(c("dim")).child(meta_line(&run));

        let sections = steps.iter().map(|step| {
            let idx = step["idx"].as_u64().unwrap_or(0) as u32;
            let open = self.opened.get(&idx).copied().unwrap_or_else(|| open_by_default(text(step, "status")));
            div().flex().flex_col().flex_none().child(self.step_header(step, open, cx)).when(open, |d| d.child(self.lines_of_step(idx, &numbered)))
        });
        let empty = lines.is_empty().then_some(if running { "Waiting for output..." } else { "This run wrote no output." });

        base.child(header)
            .child(meta)
            .when_some(headline, |d, headline| d.child(div().flex_none().px(z(20.0)).pt(z(10.0)).font_family(mono()).text_size(z(tokens::text::BODY)).text_color(ui::danger()).child(headline)))
            .child(
                div()
                    .id("run-log")
                    .flex_1()
                    .min_h_0()
                    .mt(z(10.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .border_t_1()
                    .border_color(c("border"))
                    .pb(z(12.0))
                    .children(sections)
                    .when_some(empty, |d, text| d.child(div().debug_selector(|| "run-empty".into()).px(z(20.0)).py(z(10.0)).text_size(z(tokens::text::BODY)).text_color(c("dim")).child(text))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{log_text, meta_line, open_by_default};
    use serde_json::json;

    #[gpui::test]
    fn a_failed_catch_up_tries_again_on_the_next_news(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        let _runs = crate::daemon::runs_test_lock();
        let view = cx.new(|cx| super::RunView::new("r-1".into(), cx));
        view.update(cx, |v, _| {
            assert!(!v.read_again(), "nothing failed");
            v.error = Some("no ktrl daemon answers".into());
            assert!(v.read_again());
        });
    }

    #[gpui::test]
    fn a_failed_read_waits_for_news_and_does_not_loop(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        use ktrlr_proto::RpcError;
        use std::sync::{Arc, Mutex};

        let _runs = daemon::runs_test_lock();
        let calls = Arc::new(Mutex::new(0));
        let call: super::Call = Arc::new({
            let calls = calls.clone();
            move |_, _| {
                let mut calls = calls.lock().unwrap();
                *calls += 1;
                // run_until_parked never returns when every failure starts the next read.
                assert!(*calls < 5, "a failed read retried in a loop");
                Err(RpcError::new(ktrlr_proto::ErrorKind::NotFound, "run not found"))
            }
        });
        let view = cx.new(|cx| super::RunView::with_call("r-1".into(), call, cx));
        view.update(cx, |v, cx| v.catch_up(cx));
        cx.run_until_parked();
        assert_eq!(*calls.lock().unwrap(), 1, "one attempt, not a loop");
        view.update(cx, |v, cx| v.on_news(cx));
        cx.run_until_parked();
        assert_eq!(*calls.lock().unwrap(), 2, "news retries once");
    }

    /// A run on a daemon whose stream the test cuts: lines reach the app only through `run.logs` or the events the test sends.
    #[gpui::test]
    fn an_open_view_reads_what_a_run_wrote_and_how_it_ended_while_the_stream_was_away(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        use serde_json::Value;
        use std::sync::{Arc, Mutex};

        let _runs = daemon::runs_test_lock();
        let line = |id: i64| json!({"id": id, "run_id": "r-1", "step": 0, "stream": "stdout", "text": format!("l{id}")});
        let detail = |status: &str| json!({"run": {"id": "r-1", "machine": "local", "status": status}, "steps": []});
        // The status and how many lines the daemon has.
        let remote = Arc::new(Mutex::new(("running", 2)));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let call: super::Call = Arc::new({
            let (remote, calls) = (remote.clone(), calls.clone());
            move |method, params| {
                calls.lock().unwrap().push(method.to_owned());
                let (status, written) = *remote.lock().unwrap();
                Ok(match method {
                    "run.show" => detail(status),
                    _ => {
                        let after = params["after"].as_i64().unwrap();
                        json!({"lines": (after + 1..=written).map(line).collect::<Vec<Value>>(), "next": written.max(after), "finished": status == "succeeded"})
                    }
                })
            }
        });
        let held = || daemon::with_runs(|r| r.lines_of("r-1").iter().map(|l| l["id"].as_i64().unwrap()).collect::<Vec<_>>());
        let snapshot = |seq, runs: Vec<Value>| daemon::apply_snapshot_for_test(seq, json!({"machine": "local", "sessions": [], "runs": runs}));

        daemon::set_runs_for_test(vec![detail("running")]);
        let view = cx.new(|cx| super::RunView::with_call("r-1".into(), call, cx));
        view.update(cx, |v, cx| v.catch_up(cx));
        cx.run_until_parked();
        assert_eq!(held(), [1, 2]);

        // The stream drops, the run writes 3 and 4, and the stream is back before 5.
        *remote.lock().unwrap() = ("running", 5);
        snapshot(10, vec![detail("running")]);
        daemon::apply_run_event_for_test(11, "run.log", json!({"run_id": "r-1", "lines": [line(5)]}));
        view.update(cx, |v, cx| v.on_news(cx));
        cx.run_until_parked();
        assert_eq!(held(), [1, 2, 3, 4, 5], "the lines of the gap, and line 5 once");

        let asked = calls.lock().unwrap().len();
        daemon::apply_run_event_for_test(12, "run.log", json!({"run_id": "r-1", "lines": [line(6)]}));
        view.update(cx, |v, cx| v.on_news(cx));
        cx.run_until_parked();
        assert_eq!(calls.lock().unwrap().len(), asked, "news without a gap asks the daemon nothing");

        // It ends while the stream is away: the snapshot leaves it out.
        *remote.lock().unwrap() = ("succeeded", 7);
        snapshot(20, Vec::new());
        view.update(cx, |v, cx| v.on_news(cx));
        cx.run_until_parked();
        assert_eq!(held(), [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(daemon::with_runs(|r| r.run("r-1").map(|run| run["status"].clone())), Some(json!("succeeded")));
        daemon::set_runs_for_test(Vec::new());
    }

    #[test]
    fn the_meta_line_names_kind_machine_start_and_duration() {
        let run = json!({"kind": "session.create", "machine": "local", "started_at": "2026-12-05T10:00:00Z", "ended_at": "2026-12-05T10:00:02.2Z"});
        let line = meta_line(&run);
        assert!(line.starts_with("session.create \u{b7} local \u{b7} started ") && line.ends_with(" \u{b7} 2.2s"), "{line}");
    }

    #[test]
    fn copy_log_is_every_line_with_its_time() {
        let lines = [json!({"at": "2026-12-05T10:00:00Z", "text": "one"}), json!({"at": "2026-12-05T10:00:01Z", "text": "two"})];
        let copied = log_text(&lines);
        let rows: Vec<&str> = copied.lines().collect();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].ends_with(" one") && rows[1].ends_with(" two"), "{copied}");
    }

    #[test]
    fn running_and_failed_steps_open_by_default() {
        assert!(open_by_default("running") && open_by_default("failed"));
        assert!(!open_by_default("succeeded") && !open_by_default("skipped"));
    }
}
