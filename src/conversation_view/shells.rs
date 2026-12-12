//! The conversation's background shells (Hayden, t-ab9sb0l6): the shells and monitors an agent left running past the
//! call that started them (claude's `run_in_background` Bash, Monitor). The call itself ends at once, so its turn's
//! group stops spinning; the shell shows here instead, from a chip in the line under the composer, with its state, its
//! last lines, the addresses it printed and Stop. A finished shell stays until the person dismisses it.

use std::collections::{HashMap, HashSet};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use super::{ChipLook, ChipMenu, ConversationView, duration_words, first_line, plural};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::status::RunStatus;
use crate::ui::{self, Icon, mono, tokens};

/// How many of a shell's last lines the popover shows.
const TAIL_LINES: usize = 6;
/// How often the popover reads a running shell's output again.
const POLL: std::time::Duration = std::time::Duration::from_millis(1500);
const WIDTH: f32 = 480.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShellRun {
    Running,
    Completed,
    Failed,
    /// Someone stopped it, or the agent's process ended with it.
    Stopped,
    /// The agent's process ended before it said how the shell ended.
    Lost,
}

impl ShellRun {
    fn status(self) -> RunStatus {
        match self {
            ShellRun::Running => RunStatus::Running,
            ShellRun::Completed => RunStatus::Succeeded,
            ShellRun::Failed => RunStatus::Failed,
            ShellRun::Stopped | ShellRun::Lost => RunStatus::Cancelled,
        }
    }
}

/// One background shell of the conversation, by the id of the call that started it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Shell {
    pub id: String,
    pub title: String,
    pub command: String,
    pub run: ShellRun,
    pub exit_code: Option<i64>,
    pub started_at: Option<u64>,
    pub duration_ms: Option<u64>,
}

/// The conversation's background shells the chip and its list show: every running one first, then the ones that
/// ended in the current turn window (`session_info::Window`), each part newest first, without the ones the person
/// dismissed. The subagents chip follows the same rule. `stopped`: the agent's
/// process ended, and claude's shells end with it.
pub(super) fn shells(items: &[Value], stopped: bool, dismissed: &HashSet<String>) -> Vec<Shell> {
    let window = super::session_info::window(items);
    let mut listed: Vec<Shell> = items
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, i)| i["kind"] == "tool" && i["tool"]["background"].is_object())
        .filter_map(|(position, i)| {
            let id = i["id"].as_str()?;
            if dismissed.contains(id) {
                return None;
            }
            let task = &i["tool"]["background"];
            let input = &i["tool"]["input"];
            let command = input["command"].as_str().unwrap_or_default().trim().to_owned();
            let title = input["description"].as_str().map(first_line).map(str::trim).filter(|t| !t.is_empty()).map_or_else(|| first_line(&command).to_owned(), str::to_owned);
            let run = match task["status"].as_str().unwrap_or_default() {
                "running" if stopped => ShellRun::Stopped,
                "running" => ShellRun::Running,
                "completed" => ShellRun::Completed,
                "failed" => ShellRun::Failed,
                "stopped" => ShellRun::Stopped,
                _ => ShellRun::Lost,
            };
            let started_at = task["started_at"].as_u64().or(i["started_at"].as_u64());
            let duration_ms = task["duration_ms"].as_u64();
            let ended_at = started_at.zip(duration_ms).map(|(start, took)| start + took);
            if run != ShellRun::Running && !window.holds(position, ended_at) {
                return None;
            }
            Some(Shell { id: id.to_owned(), title, command, run, exit_code: task["exit_code"].as_i64(), started_at, duration_ms })
        })
        .collect();
    listed.sort_by_key(|s| s.run != ShellRun::Running);
    listed
}

/// What the shells chip says and how it looks, as the subagents chip does (`session_info::tally_face`); None hides it.
pub(super) fn chip_face(shells: &[Shell]) -> Option<(String, Option<RunStatus>)> {
    let running = shells.iter().filter(|s| s.run == ShellRun::Running).count();
    let failed = shells.iter().filter(|s| s.run == ShellRun::Failed).count();
    super::session_info::tally_face(super::session_info::Tally { running, failed, ended: shells.len() - running - failed }, "shell", "shells", "ended")
}

/// How a shell that is not running ended: "Exited 0 after 3m 5s", "Failed with exit code 1", "Stopped after 4s".
pub(super) fn ended_words(shell: &Shell) -> String {
    let after = shell.duration_ms.map(|ms| format!(" after {}", duration_words(ms))).unwrap_or_default();
    match (shell.run, shell.exit_code) {
        (ShellRun::Running, _) => "Running".to_owned(),
        (ShellRun::Completed, code) => format!("Exited {}{after}", code.unwrap_or(0)),
        (ShellRun::Failed, Some(code)) => format!("Failed with exit code {code}{after}"),
        (ShellRun::Failed, None) => format!("Failed{after}"),
        (ShellRun::Stopped, _) => format!("Stopped{after}"),
        (ShellRun::Lost, _) => "Ended with the agent's process".to_owned(),
    }
}

/// What a tool row of a call that started a background shell says, beside its mark.
pub(super) fn row_words(tool: &Value) -> Option<(String, RunStatus)> {
    let status = tool["background"]["status"].as_str()?;
    Some(match status {
        "running" => ("Running in the background".to_owned(), RunStatus::Running),
        "completed" => ("Background shell exited".to_owned(), RunStatus::Succeeded),
        "failed" => ("Background shell failed".to_owned(), RunStatus::Failed),
        _ => ("Background shell stopped".to_owned(), RunStatus::Cancelled),
    })
}

/// The run line's note on the shells a finished run left running: " · 1 shell in the background".
pub(super) fn left_running(items: &[Value]) -> Option<String> {
    let running = items.iter().filter(|i| i["tool"]["background"]["status"] == "running").count();
    (running > 0).then(|| format!("{} in the background", plural(running, "shell", "shells")))
}

/// What `conversation.task_output` answered for a shell.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Tail {
    pub lines: Vec<String>,
    pub urls: Vec<String>,
    pub error: Option<String>,
}

impl Tail {
    pub(super) fn of(reply: Result<Value, String>) -> Tail {
        match reply {
            Ok(out) => {
                let text = out["output"].as_str().unwrap_or_default();
                let lines: Vec<&str> = text.lines().collect();
                let start = lines.len().saturating_sub(TAIL_LINES);
                let start = start + lines[start..].iter().take_while(|l| l.trim().is_empty()).count();
                Tail {
                    lines: lines[start..].iter().map(|l| (*l).to_owned()).collect(),
                    urls: out["urls"].as_array().into_iter().flatten().filter_map(|u| u.as_str().map(str::to_owned)).collect(),
                    error: None,
                }
            }
            Err(error) => Tail { error: Some(error), ..Tail::default() },
        }
    }
}

/// The shells popover's state in the view.
#[derive(Default)]
pub(super) struct Shells {
    pub tails: HashMap<String, Tail>,
    pub dismissed: HashSet<String>,
    pub poll: Option<Task<()>>,
}

impl ConversationView {
    fn listed_shells(&self) -> Vec<Shell> {
        daemon::with_conversation(&self.session, self.terminal.as_deref(), |c| c.map(|c| shells(&c.items, super::session_info::stopped(&c.view), &self.shells.dismissed))).unwrap_or_default()
    }

    /// The context line's shells chip, while the conversation has any.
    pub(super) fn shells_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (label, status) = chip_face(&self.listed_shells())?;
        let look = status.map_or(ChipLook::Quiet, ChipLook::Status);
        Some(self.chip(ChipMenu::Shells, label, "Shells the agent runs in the background".to_owned(), look, true, cx))
    }

    /// Opens the shells popover from elsewhere (a tool row).
    pub(super) fn open_shells(&mut self, cx: &mut Context<Self>) {
        self.chip_menu = Some(ChipMenu::Shells);
        self.menu_list = ui::MenuList::default();
        self.watch_shells(cx);
        cx.notify();
    }

    /// Reads the listed shells' output while the popover is open: once for an ended shell, again and again for a running one.
    pub(super) fn watch_shells(&mut self, cx: &mut Context<Self>) {
        self.shells.poll = Some(cx.spawn(async move |this, cx| {
            let mut read: HashSet<String> = HashSet::new();
            loop {
                let Ok(Some(due)) = this.update(cx, |this, _| {
                    (this.chip_menu == Some(ChipMenu::Shells)).then(|| {
                        let due: Vec<String> = this.listed_shells().into_iter().filter(|s| s.run == ShellRun::Running || !read.contains(&s.id)).map(|s| s.id).collect();
                        (due, this.params(json!({})))
                    })
                }) else {
                    return;
                };
                let (due, params) = due;
                for call in due {
                    let mut params = params.clone();
                    params["call"] = json!(call);
                    let reply = cx.background_executor().spawn(async move { daemon::call("conversation.task_output", params).map_err(|e| e.message) }).await;
                    read.insert(call.clone());
                    let tail = Tail::of(reply);
                    if this
                        .update(cx, |this, cx| {
                            if this.shells.tails.get(&call) != Some(&tail) {
                                this.shells.tails.insert(call, tail);
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                cx.background_executor().timer(POLL).await;
            }
        }));
    }

    /// `conversation.shells`: shows or hides the popover (toggles without `shown`) and answers what it lists.
    pub(crate) fn shells_act(&mut self, shown: Option<bool>, cx: &mut Context<Self>) -> Value {
        let open = self.chip_menu == Some(ChipMenu::Shells);
        match shown.unwrap_or(!open) {
            true if !open => self.open_shells(cx),
            false if open => {
                self.chip_menu = None;
                cx.notify();
            }
            _ => {}
        }
        let listed: Vec<Value> = self.listed_shells().iter().map(|s| json!({ "call": s.id, "title": s.title, "status": format!("{:?}", s.run).to_lowercase() })).collect();
        json!({ "shown": self.chip_menu == Some(ChipMenu::Shells), "shells": listed })
    }

    fn stop_shell(&mut self, call: &str, cx: &mut Context<Self>) {
        self.call("conversation.task_stop", json!({ "call": call }), cx);
    }

    fn dismiss_shell(&mut self, call: &str, cx: &mut Context<Self>) {
        self.shells.dismissed.insert(call.to_owned());
        self.shells.tails.remove(call);
        if self.listed_shells().is_empty() {
            self.chip_menu = None;
        }
        cx.notify();
    }

    /// The shells popover, hung from its chip.
    pub(super) fn shells_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let shells = self.listed_shells();
        let split = shells.iter().position(|s| s.run != ShellRun::Running).filter(|at| *at > 0);
        let this = cx.entity().downgrade();
        let body = div()
            .id("conversation-shells-menu")
            .debug_selector(|| "conversation-shells-menu".into())
            .occlude()
            .flex()
            .flex_col()
            .w(z(WIDTH))
            .max_h(z(480.0))
            .overflow_y_scroll()
            .p(z(4.0))
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(c("border"))
            .bg(c("popover"))
            .shadow_lg()
            .text_size(z(tokens::text::BODY))
            .on_mouse_down_out(move |_, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.chip_menu = None;
                    cx.notify();
                });
            })
            .children(shells.into_iter().enumerate().flat_map(|(n, shell)| {
                let label = match (n, shell.run == ShellRun::Running) {
                    (0, true) if split.is_some() => Some("Running"),
                    (n, false) if split == Some(n) => Some("Finished"),
                    _ => None,
                };
                let label = label.map(|text| div().px(z(8.0)).pt(z(6.0)).pb(z(2.0)).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(text).into_any_element());
                label.into_iter().chain(std::iter::once(self.shell_card(n, shell, cx)))
            }));
        deferred(ui::popover::place(self.anchors.below(ChipMenu::Shells.anchor(), Point::default())).child(body)).with_priority(2).into_any_element()
    }

    fn shell_card(&self, n: usize, shell: Shell, cx: &mut Context<Self>) -> AnyElement {
        let tail = self.shells.tails.get(&shell.id).cloned().unwrap_or_default();
        let machine = self.machine();
        let (reveal, stop, dismiss) = (shell.id.clone(), shell.id.clone(), shell.id.clone());
        let running = shell.run == ShellRun::Running;
        let when: AnyElement = match (running, shell.started_at) {
            (true, Some(start)) => ui::time::live_clock(("conversation-shell-clock", n), start).into_any_element(),
            _ => ended_words(&shell).into_any_element(),
        };
        let action: AnyElement = if running {
            ui::Button::new(("conversation-shell-stop", n), "Stop", ui::ButtonKind::Secondary).compact().on_click(cx.listener(move |this, _, _, cx| this.stop_shell(&stop, cx))).into_any_element()
        } else {
            ui::icon_button(("conversation-shell-dismiss", n), Icon::Close, false)
                .size(z(20.0))
                .tooltip(ui::tip("Dismiss"))
                .on_click(cx.listener(move |this, _, _, cx| this.dismiss_shell(&dismiss, cx)))
                .into_any_element()
        };
        let head = div()
            .flex()
            .items_center()
            .gap(z(8.0))
            .min_h(z(tokens::size::MENU_ROW))
            .child(ui::status_mark::run_mark(shell.run.status(), 12.0))
            .child(
                div()
                    .id(("conversation-shell-title", n))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .cursor_pointer()
                    .text_color(c("foreground"))
                    .hover(|s| s.underline())
                    .tooltip(ui::tip("Show the call in the conversation"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.chip_menu = None;
                        this.reveal(&reveal, cx);
                    }))
                    .child(shell.title.clone()),
            )
            .child(div().flex_none().text_size(z(tokens::text::CAPTION)).text_color(if shell.run == ShellRun::Failed { ui::danger() } else { c("dim") }).child(when))
            .child(div().flex_none().child(action));
        let urls = (!tail.urls.is_empty()).then(|| {
            div().flex().flex_wrap().gap_x(z(10.0)).children(tail.urls.iter().enumerate().map(|(u, url)| {
                let (open, machine) = (url.clone(), machine.clone());
                div()
                    .id(("conversation-shell-url", n * 16 + u))
                    .flex()
                    .items_center()
                    .gap(z(4.0))
                    .cursor_pointer()
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("accent"))
                    .hover(|s| s.underline())
                    .tooltip(ui::tip(format!("Open {url}")))
                    .on_click(move |_, _, cx| crate::links::open_url_from(&open, machine.as_deref(), cx))
                    .child(ui::icon(Icon::ExternalLink, 12.0, c("accent")))
                    .child(url.clone())
            }))
        });
        let output = (!tail.lines.is_empty() || tail.error.is_some()).then(|| {
            let lines: Vec<AnyElement> = match &tail.error {
                Some(error) => vec![div().text_color(c("dim")).truncate().child(format!("Couldn't read its output: {error}")).into_any_element()],
                None => tail.lines.iter().map(|l| div().truncate().child(if l.is_empty() { " ".to_owned() } else { l.clone() }).into_any_element()).collect(),
            };
            div()
                .flex()
                .flex_col()
                .px(z(8.0))
                .py(z(6.0))
                .rounded(z(tokens::radius::SM))
                .bg(c("code"))
                .text_color(c("code_foreground"))
                .font_family(mono())
                .text_size(z(tokens::text::CAPTION))
                .children(lines)
        });
        div()
            .id(("conversation-shell", n))
            .debug_selector(move || format!("conversation-shell-{n}"))
            .flex()
            .flex_col()
            .gap(z(4.0))
            .px(z(8.0))
            .pb(z(8.0))
            .when(n > 0, |d| d.border_t_1().border_color(c("border")).pt(z(4.0)))
            .child(head)
            .when(!shell.command.is_empty(), |d| {
                d.child(
                    div()
                        .id(("conversation-shell-command", n))
                        .pl(z(20.0))
                        .truncate()
                        .font_family(mono())
                        .text_size(z(tokens::text::CAPTION))
                        .text_color(c("dim"))
                        .tooltip(ui::tip(shell.command.clone()))
                        .child(format!("$ {}", first_line(&shell.command))),
                )
            })
            .children(urls.map(|u| u.pl(z(20.0))))
            .children(output)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Shell, ShellRun, Tail, chip_face, ended_words, left_running, shells};
    use crate::status::RunStatus;
    use serde_json::{Value, json};
    use std::collections::HashSet;

    fn call(id: &str, background: Value) -> Value {
        json!({"id": id, "kind": "tool", "started_at": 1000, "tool": {"name": "Bash", "status": "done", "input": {"command": "uv run zensical serve --dev-addr 127.0.0.1:8765", "description": "Start the preview server"}, "background": background}})
    }

    #[test]
    fn shells_list_background_calls_newest_first_without_the_dismissed() {
        let items = [
            call("a", json!({"id": "b1", "status": "completed", "exit_code": 0, "duration_ms": 65_000})),
            json!({"id": "x", "kind": "tool", "tool": {"name": "Bash", "status": "done", "input": {"command": "ls"}}}),
            call("b", json!({"id": "b2", "status": "running", "started_at": 5000})),
        ];
        let listed = shells(&items, false, &HashSet::new());
        let running_first = [items[2].clone(), items[0].clone()];
        assert_eq!(shells(&running_first, false, &HashSet::new())[0].id, "b", "a running shell lists first whatever its age");
        assert_eq!(listed.iter().map(|s| (s.id.as_str(), s.run)).collect::<Vec<_>>(), [("b", ShellRun::Running), ("a", ShellRun::Completed)]);
        assert_eq!(listed[0].title, "Start the preview server");
        assert_eq!(listed[0].started_at, Some(5000));
        assert_eq!(chip_face(&listed), Some(("1 shell running".to_owned(), Some(RunStatus::Running))));
        assert_eq!(ended_words(&listed[1]), "Exited 0 after 1m 5s");

        let dismissed = HashSet::from(["a".to_owned()]);
        assert_eq!(shells(&items, false, &dismissed).len(), 1, "a dismissed shell leaves the list");
        assert_eq!(shells(&items, true, &HashSet::new())[0].run, ShellRun::Stopped, "a stopped agent took its shells with it");
        assert_eq!(left_running(&items).as_deref(), Some("1 shell in the background"));
    }

    #[test]
    fn the_chip_counts_running_then_failed_then_ended_shells_and_ended_words_name_the_exit() {
        let shell = |run, exit_code| Shell { id: "a".into(), title: "t".into(), command: String::new(), run, exit_code, started_at: None, duration_ms: Some(2000) };
        assert_eq!(chip_face(&[shell(ShellRun::Failed, Some(3)), shell(ShellRun::Completed, Some(0))]), Some(("1 shell failed".to_owned(), Some(RunStatus::Failed))));
        assert_eq!(chip_face(&[shell(ShellRun::Completed, Some(0)), shell(ShellRun::Stopped, None)]), Some(("2 shells ended".to_owned(), None)));
        assert_eq!(chip_face(&[]), None, "no shell in the window: no chip");
        assert_eq!(ended_words(&shell(ShellRun::Failed, Some(3))), "Failed with exit code 3 after 2s");
        assert_eq!(ended_words(&shell(ShellRun::Stopped, None)), "Stopped after 2s");
    }

    /// t-uwym99oc: an ended shell stays only for the turn window, as an ended subagent does; a running one stays.
    #[test]
    fn an_ended_shell_leaves_once_the_person_writes_again_and_a_running_one_stays() {
        let said = |id: &str, at: Option<u64>| json!({"id": id, "kind": "user", "text": "go on", "started_at": at});
        let items = [
            call("old", json!({"id": "b1", "status": "completed", "exit_code": 0})),
            call("server", json!({"id": "b2", "status": "running"})),
            call("late", json!({"id": "b3", "status": "failed", "exit_code": 1, "started_at": 1000, "duration_ms": 9000})),
            said("u2", Some(5000)),
        ];
        let listed: Vec<_> = shells(&items, false, &HashSet::new()).into_iter().map(|s| s.id).collect();
        assert_eq!(listed, ["server", "late"], "one that ended after the person wrote stays; one read back with no times goes by its place");
        let cleared = [items[0].clone(), json!({"id": "c", "kind": "event", "event": {"kind": "cleared"}})];
        assert!(shells(&cleared, false, &HashSet::new()).is_empty(), "/clear opens a new window too");
    }

    #[test]
    fn a_tail_keeps_the_last_lines_and_the_urls() {
        let output = (1..=10).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        let tail = Tail::of(Ok(json!({"output": output, "urls": ["http://127.0.0.1:8765/"]})));
        assert_eq!(tail.lines.first().map(String::as_str), Some("line 5"));
        assert_eq!(tail.lines.len(), 6);
        assert_eq!(tail.urls, ["http://127.0.0.1:8765/"]);
        assert_eq!(Tail::of(Err("gone".into())).error.as_deref(), Some("gone"));
        let padded = Tail::of(Ok(json!({"output": "a\n\n\nb\nc\nd\ne"})));
        assert_eq!(padded.lines, ["b", "c", "d", "e"], "the box does not start on blank lines");
    }
}
