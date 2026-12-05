//! A run as a pane (`{ "view": "run", "props": { "run": id } }`), after Hive
//! Desktop's action run detail: the title and status, a meta line, the error
//! above the log, and the log as numbered lines with their time. ktrlr runs
//! have steps, so the lines sit in one section per step. It reads the run
//! state `daemon.rs` keeps from the `runs` topic, catches up with `run.logs`
//! for what came before it opened, and acts through the window's commands
//! (`run.cancel`, `run.retry`), which the window runs for it.

use std::collections::HashMap;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::daemon;
use crate::settings::{self, color as c, z};
use crate::ui::{self, Icon, Tone, time};

pub const VIEW: &str = "run";

const SPINNER: &[u8] = include_bytes!("../assets/sessions/spinner.svg");
/// Lines drawn per step: the newest. Copy log still copies every line held.
const SHOWN_LINES: usize = 1000;
/// `run.logs` pages are this long; the catch-up asks again until one is short.
const PAGE: usize = 1000;

/// What the view asks the window to do: the window owns the daemon calls.
pub enum RunViewEvent {
    Cancel,
    Retry,
}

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
    _watch: Task<()>,
}

pub fn text<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

fn mono() -> SharedString {
    settings::get().font_family.clone().into()
}

/// A step starts open when it is running or failed.
fn open_by_default(status: &str) -> bool {
    matches!(status, "running" | "queued" | "failed")
}

/// The words on the status badge, and its tone.
pub fn badge(status: &str) -> (&'static str, Tone) {
    match status {
        "running" => ("Running", Tone::Accent),
        "queued" => ("Queued", Tone::Neutral),
        "succeeded" => ("Succeeded", Tone::Success),
        "failed" => ("Failed", Tone::Danger),
        "cancelled" => ("Cancelled", Tone::Neutral),
        _ => ("Unknown", Tone::Neutral),
    }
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
        let changes = daemon::watch();
        let watch = cx.spawn(async move |this, cx| {
            while changes.recv().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        let mut view = RunView { run_id, opened: HashMap::new(), scroll: ScrollHandle::new(), follow: true, error: None, copied: false, _watch: watch };
        view.catch_up(cx);
        view
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Reads what the run wrote before this view opened: the run itself when
    /// the stream never named it, then the lines after the last one held.
    /// Events that arrive meanwhile merge by line id, so nothing doubles.
    fn catch_up(&mut self, cx: &mut Context<Self>) {
        // A window test seeds the state it wants, and there is no daemon to ask.
        if cfg!(test) {
            return;
        }
        let id = self.run_id.clone();
        cx.spawn(async move |this, cx| {
            let known = daemon::with_runs(|r| r.has_detail(&id));
            if !known {
                let shown = cx.background_executor().spawn({ let id = id.clone(); async move { daemon::call("run.show", json!({ "run": id })) } }).await;
                match shown {
                    Ok(detail) => daemon::update_runs(|r| r.insert(detail)),
                    Err(e) => {
                        let _ = this.update(cx, |this, cx| {
                            this.error = Some(e.message);
                            cx.notify();
                        });
                        return;
                    }
                }
            }
            loop {
                let after = daemon::with_runs(|r| r.last_line(&id)).unwrap_or(0);
                let page = cx.background_executor().spawn({ let id = id.clone(); async move { daemon::call("run.logs", json!({ "run": id, "after": after, "limit": PAGE })) } }).await;
                let page = match page {
                    Ok(page) => page,
                    // A remote run's log may answer not_found until the hub routes run.logs (remote machines slice 3).
                    Err(e) => {
                        let _ = this.update(cx, |this, cx| {
                            this.error = Some(e.message);
                            cx.notify();
                        });
                        return;
                    }
                };
                let lines = page["lines"].as_array().cloned().unwrap_or_default();
                let more = lines.len() >= PAGE;
                daemon::update_runs(|r| r.merge_lines(&id, lines));
                if !more {
                    return;
                }
            }
        })
        .detach();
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
            .child(div().flex_1().min_w_0().truncate().text_size(z(13.0)).font_weight(FontWeight::MEDIUM).child(text(step, "title").to_owned()))
            .when_some(took, |d, took| d.child(div().flex_none().text_size(z(11.5)).text_color(c("dim")).child(took)))
    }

    fn lines_of_step(&self, step: u32, numbered: &[(usize, Value)]) -> impl IntoElement {
        let own: Vec<&(usize, Value)> = numbered.iter().filter(|(_, l)| l["step"].as_u64() == Some(u64::from(step))).collect();
        let hidden = own.len().saturating_sub(SHOWN_LINES);
        div()
            .flex()
            .flex_col()
            .pb(z(6.0))
            .when(hidden > 0, |d| d.child(div().px(z(20.0)).py(z(4.0)).text_size(z(11.5)).text_color(c("dim")).child(format!("{hidden} earlier lines are not drawn. Copy log has all of them."))))
            .children(own.into_iter().skip(hidden).map(|(n, line)| log_line(*n, line)))
    }
}

pub fn step_status_icon(status: &str) -> AnyElement {
    match status {
        "running" => svg()
            .data(SPINNER)
            .size(z(14.0))
            .flex_none()
            .text_color(c("working"))
            .with_timed_transformation(TimedTransformation::rotation(std::time::Duration::from_millis(900), Transformation::default()).with_max_fps(30.0))
            .into_any_element(),
        "succeeded" => ui::icon(Icon::StatusDone, 14.0, c("working")).into_any_element(),
        "failed" => ui::icon(Icon::StatusCancelled, 14.0, ui::danger()).into_any_element(),
        "cancelled" => ui::icon(Icon::StatusCancelled, 14.0, c("dim")).into_any_element(),
        _ => ui::icon(Icon::StatusOpen, 14.0, c("dim")).into_any_element(),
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
        .text_size(z(12.0))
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
        .rounded(z(7.0))
        .border_1()
        .border_color(c("border"))
        .text_size(z(12.5))
        .text_color(c("foreground"))
        .when(!enabled, |d| d.opacity(0.4).cursor(CursorStyle::OperationNotAllowed))
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(c("hover"))))
        .child(label)
}

impl Render for RunView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = div().id("run-view").size_full().flex().flex_col().bg(c("surface")).text_color(c("foreground")).font_family(settings::get().ui_font_family.clone());
        let found = daemon::with_runs(|r| r.run(&self.run_id).cloned().zip(Some((r.steps(&self.run_id).to_vec(), r.lines_of(&self.run_id)))));
        let Some((run, (steps, lines))) = found else {
            let message = self.error.clone().unwrap_or_else(|| "Loading the run\u{2026}".into());
            return base.items_center().justify_center().text_size(z(13.0)).text_color(c("dim")).child(message).into_any_element();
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
            .h(z(48.0))
            .border_b_1()
            .border_color(c("border"))
            .child(div().min_w_0().truncate().text_size(z(15.0)).font_weight(FontWeight::SEMIBOLD).child(text(&run, "title").to_owned()))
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
            .child({
                action("run-cancel", "Cancel", running).when(running, |d| d.on_click(cx.listener(|_, _, _, cx| cx.emit(RunViewEvent::Cancel))))
            })
            .child({
                let failed = status == "failed";
                action("run-retry", "Retry", failed).when(failed, |d| d.on_click(cx.listener(|_, _, _, cx| cx.emit(RunViewEvent::Retry))))
            });
        let meta = div().flex_none().px(z(20.0)).pt(z(10.0)).text_size(z(12.0)).text_color(c("dim")).child(meta_line(&run));

        let sections = steps.iter().map(|step| {
            let idx = step["idx"].as_u64().unwrap_or(0) as u32;
            let open = self.opened.get(&idx).copied().unwrap_or_else(|| open_by_default(text(step, "status")));
            div().flex().flex_col().flex_none().child(self.step_header(step, open, cx)).when(open, |d| d.child(self.lines_of_step(idx, &numbered)))
        });
        let empty = lines.is_empty().then_some(if running { "Waiting for output..." } else { "This run wrote no output." });

        base.child(header)
            .child(meta)
            .when_some(headline, |d, headline| d.child(div().flex_none().px(z(20.0)).pt(z(10.0)).font_family(mono()).text_size(z(12.5)).text_color(ui::danger()).child(headline)))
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
                    .when_some(empty, |d, text| d.child(div().debug_selector(|| "run-empty".into()).px(z(20.0)).py(z(10.0)).text_size(z(12.5)).text_color(c("dim")).child(text))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{log_text, meta_line, open_by_default};
    use serde_json::json;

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
