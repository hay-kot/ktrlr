//! Post to GitHub: the dialog that sends the person's review comments, and the agent comments they pick, to the
//! pull request of the session's branch as one review (`review.publish`). The daemon on the session's machine checks the
//! comments against the pull request's diff and posts them; this file only lists, ticks and asks.

use std::collections::HashSet;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::TextareaState;
use serde_json::json;

use super::data::{Comment, CommentKind, PublishError, PublishEvent, PublishRequest, Published, Side, bare_id};
use super::{DiffEvent, DiffView};
use crate::settings::{color as c, z};
use crate::ui::list_nav::ByKeyboard;
use crate::ui::tokens::{self, Tint};
use crate::ui::{self, Icon, dialog};

/// How far a row's keyboard mark reaches past its text, on each side.
const ROW_REACH: f32 = 8.0;

/// One comment the dialog lists.
pub(super) struct PublishRow {
    pub id: String,
    /// Where it points, and for an agent's comment who wrote it: `src/auth.rs · +52 to +55 · claude · issue`.
    pub place: String,
    pub text: String,
    pub agent: bool,
}

pub(super) struct PublishDialog {
    /// Each dialog gets a number, so an answer for one that was closed is not taken for the open one's.
    pub(super) seq: u64,
    pub(super) number: u64,
    pub(super) rows: Vec<PublishRow>,
    pub(super) ticked: HashSet<String>,
    pub(super) event: PublishEvent,
    pub(super) summary: Entity<TextareaState>,
    /// One keyboard stop per row, in the rows' order. A posted row has no box and Tab skips it.
    pub(super) row_focus: Vec<FocusHandle>,
    pub(super) event_focus: FocusHandle,
    /// The focus mark shows only while the keyboard put focus there, never after a click.
    pub(super) by_keyboard: ByKeyboard,
    /// The dry run's answer. It covers every row, so ticking never asks again.
    pub(super) plan: Option<Published>,
    pub(super) planning: bool,
    pub(super) posting: bool,
    pub(super) error: Option<PublishError>,
}

/// What Tab visits, in the dialog's order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Stop {
    Row(usize),
    Event,
    Summary,
}

impl PublishDialog {
    pub(super) fn summary(&self) -> &Entity<TextareaState> {
        &self.summary
    }

    pub(super) fn summary_focused(&self, window: &Window, cx: &App) -> bool {
        self.summary.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Each comment row that can still be ticked, then the review control, then the summary.
    pub(super) fn stops(&self) -> Vec<Stop> {
        let rows = self.rows.iter().enumerate().filter(|(_, r)| !self.posted(&r.id)).map(|(i, _)| Stop::Row(i));
        rows.chain([Stop::Event, Stop::Summary]).collect()
    }

    fn handle(&self, stop: Stop, cx: &App) -> FocusHandle {
        match stop {
            Stop::Row(i) => self.row_focus[i].clone(),
            Stop::Event => self.event_focus.clone(),
            Stop::Summary => self.summary.read(cx).focus_handle(cx),
        }
    }

    pub(super) fn focused_stop(&self, window: &Window, cx: &App) -> Option<Stop> {
        self.stops().into_iter().find(|stop| self.handle(*stop, cx).is_focused(window))
    }

    fn shows_focus(&self, handle: &FocusHandle, window: &Window) -> bool {
        self.by_keyboard.shows() && handle.is_focused(window)
    }

    pub(super) fn posted(&self, id: &str) -> bool {
        self.plan.as_ref().is_some_and(|p| p.posted_before.iter().any(|b| bare_id(b) == bare_id(id)))
    }

    /// The ticked comments that are not on the pull request yet, in the list's order.
    pub(super) fn chosen(&self) -> Vec<&PublishRow> {
        self.rows.iter().filter(|r| self.ticked.contains(&r.id) && !self.posted(&r.id)).collect()
    }

    pub(super) fn chosen_outside(&self) -> usize {
        let Some(plan) = &self.plan else { return 0 };
        self.chosen().iter().filter(|r| plan.outside.iter().any(|o| bare_id(&o.comment) == bare_id(&r.id))).count()
    }

    /// Why Post cannot go now.
    pub(super) fn blocker(&self) -> Option<&'static str> {
        if self.posting {
            Some("Posting\u{2026}")
        } else if self.planning {
            Some("Checking the comments against the pull request")
        } else if self.plan.is_none() {
            Some("The pull request could not be read")
        } else if self.chosen().is_empty() && self.event != PublishEvent::Approve {
            Some("Tick a comment to post")
        } else {
            None
        }
    }
}

/// `+9`, `+52 to +55`, `-4`: the lines of a comment, numbered on the side they are on.
fn lines_run(comment: &Comment) -> String {
    let at = |(side, line): (Side, u32)| match side {
        Side::Additions => format!("+{line}"),
        Side::Deletions => format!("-{line}"),
    };
    let (start, end) = (comment.start(), comment.end());
    if start == end || end.1 == 0 { at(start) } else { format!("{} to {}", at(start), at(end)) }
}

fn place(comment: &Comment) -> String {
    let path = comment.path.as_deref().unwrap_or_default();
    match comment.kind {
        CommentKind::Review => "whole change".to_owned(),
        CommentKind::File => format!("{path} \u{b7} whole file"),
        CommentKind::Lines => format!("{path} \u{b7} {}", lines_run(comment)),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What the person should know before posting, from the dry run and how many of the ticked comments it put outside the diff.
pub(super) fn notes(plan: &Published, outside: usize) -> Vec<String> {
    let mut notes = Vec::new();
    if outside > 0 {
        let (verb, pronoun) = if outside == 1 { ("is", "It goes") } else { ("are", "They go") };
        notes.push(format!(
            "{} {verb} on lines the PR's diff does not have (the PR compares against {}). {pronoun} into the review summary with {} file and lines.",
            plural(outside, "comment", "comments"),
            plan.pr.base_ref,
            if outside == 1 { "its" } else { "their" },
        ));
    }
    match plan.unpushed {
        Some(n) if n > 0 => {
            let verb = if n == 1 { "is" } else { "are" };
            notes.push(format!("{} {verb} not pushed: comments are checked against the pushed head.", plural(n as usize, "commit", "commits")));
        }
        None if plan.head_differs => notes.push("This checkout is not at the PR's head: comments are checked against the pushed head.".to_owned()),
        _ => {}
    }
    notes
}

fn posted_toast(count: usize, number: u64, event: PublishEvent, review_url: Option<&str>) -> serde_json::Value {
    let comments = plural(count, "comment", "comments");
    let title = if event == PublishEvent::Pending { format!("Added {comments} to a pending review on PR #{number}") } else { format!("Posted {comments} to PR #{number}") };
    let actions: Vec<serde_json::Value> = review_url.filter(|u| !u.is_empty()).map(|url| json!({ "label": "Open on GitHub", "name": "url.open", "args": { "url": url } })).into_iter().collect();
    json!({ "title": title, "level": "info", "actions": actions })
}

fn post_failed_toast(error: &PublishError) -> serde_json::Value {
    let body = if error.hint.is_empty() { error.message.clone() } else { format!("{} ({})", error.message, error.hint) };
    json!({ "title": "Couldn't post the review", "body": body, "level": "error" })
}

impl DiffView {
    /// The comments the dialog offers: the person's, then the agents' that are open. Replies answer a thread GitHub does not have.
    fn publish_rows(&self) -> Vec<PublishRow> {
        let mine = self.drafts.iter().filter(|c| c.parent.is_none()).map(|c| PublishRow { id: c.id.clone(), place: place(c), text: c.text.clone(), agent: false });
        let theirs = self.reviews.iter().flat_map(|state| &state.open).flat_map(|review| {
            let who = if review.agent.is_empty() { review.author.clone() } else { review.agent.clone() };
            review.open_comments().map(move |c| {
                let severity = c.severity.map(|s| format!(" \u{b7} {}", s.label())).unwrap_or_default();
                PublishRow { id: c.id.clone(), place: format!("{} \u{b7} {who}{severity}", place(c)), text: c.text.clone(), agent: true }
            })
        });
        mine.chain(theirs).collect()
    }

    pub(super) fn open_publish(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let pull = self.source.pull(&self.session).ok_or("the session's branch has no open GitHub pull request")?;
        let rows = self.publish_rows();
        if rows.is_empty() {
            return Err("nothing to post: write a comment, or wait for an agent's review".into());
        }
        self.send_menu = false;
        if self.publish.is_some() {
            cx.notify();
            return Ok(());
        }
        let summary = self.comment_input("Summary (optional)", "", window, cx);
        let row_focus = rows.iter().map(|_| cx.focus_handle()).collect();
        self.publish_seq += 1;
        let ticked = rows.iter().filter(|r| !r.agent).map(|r| r.id.clone()).collect();
        self.publish = Some(PublishDialog {
            seq: self.publish_seq,
            number: pull.number,
            rows,
            ticked,
            event: PublishEvent::Comment,
            summary,
            row_focus,
            event_focus: cx.focus_handle(),
            by_keyboard: ByKeyboard::default(),
            plan: None,
            planning: true,
            posting: false,
            error: None,
        });
        self.plan_publish(window, cx);
        cx.notify();
        Ok(())
    }

    pub(super) fn close_publish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.publish = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Asks the daemon what a post of every listed comment would do, without posting. One answer serves every tick: the
    /// outside-the-diff note counts only the ticked comments among the ones it names.
    fn plan_publish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &self.publish else { return };
        let seq = dialog.seq;
        // Approve, because the other verdicts refuse a post with nothing new in it, and then the dry run would not say which comments are on the pull request already.
        let request = PublishRequest { comments: dialog.rows.iter().map(|r| r.id.clone()).collect(), event: PublishEvent::Approve, body: None, dry_run: true };
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || source.publish(&session, request));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, _, cx| {
                let Some(dialog) = this.publish.as_mut().filter(|d| d.seq == seq) else { return };
                dialog.planning = false;
                match result {
                    Ok(plan) => (dialog.plan, dialog.error) = (Some(plan), None),
                    Err(error) => dialog.error = Some(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn toggle_publish(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(dialog) = self.publish.as_mut().filter(|d| !d.posting && !d.posted(id)) else { return };
        if !dialog.ticked.remove(id) {
            dialog.ticked.insert(id.to_owned());
        }
        cx.notify();
    }

    pub(super) fn set_publish_event(&mut self, event: PublishEvent, cx: &mut Context<Self>) {
        if let Some(dialog) = self.publish.as_mut().filter(|d| !d.posting) {
            dialog.event = event;
            cx.notify();
        }
    }

    /// Tab and Shift-Tab walk the dialog's stops and wrap. The dialog is modal, so they never leave it, also while focus
    /// is still behind it.
    fn move_publish_focus(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.publish.as_mut() else { return };
        dialog.by_keyboard.key();
        let stops = dialog.stops();
        let at = dialog.focused_stop(window, cx).and_then(|stop| stops.iter().position(|s| *s == stop));
        let next = match at {
            Some(at) if backwards => (at + stops.len() - 1) % stops.len(),
            Some(at) => (at + 1) % stops.len(),
            None if backwards => stops.len() - 1,
            None => 0,
        };
        dialog.handle(stops[next], cx).focus(window, cx);
        cx.notify();
    }

    /// The dialog's keys, from the keystroke interceptor, because the summary binds Tab and Enter as actions. Answers
    /// whether the key was the dialog's. Esc is `escape_typing`'s.
    pub(super) fn publish_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(dialog) = &self.publish else { return false };
        let m = keystroke.modifiers;
        match keystroke.key.as_str() {
            "tab" if !m.platform && !m.control && !m.alt => self.move_publish_focus(m.shift, window, cx),
            "space" if !m.modified() => {
                let Some(Stop::Row(at)) = dialog.focused_stop(window, cx) else { return false };
                let id = dialog.rows[at].id.clone();
                self.toggle_publish(&id, cx);
            }
            "left" | "right" if !m.modified() && dialog.focused_stop(window, cx) == Some(Stop::Event) => {
                let step = if keystroke.key == "left" { PublishEvent::ALL.len() - 1 } else { 1 };
                let at = PublishEvent::ALL.iter().position(|e| *e == dialog.event).unwrap_or_default();
                self.set_publish_event(PublishEvent::ALL[(at + step) % PublishEvent::ALL.len()], cx);
            }
            key => match dialog::key_answer(key, &m, true) {
                Some(dialog::Answer::Confirm) => self.post_review(window, cx),
                _ => return false,
            },
        }
        if let Some(dialog) = self.publish.as_mut() {
            dialog.by_keyboard.key();
        }
        true
    }

    fn pointer_used(&mut self) {
        if let Some(dialog) = self.publish.as_mut() {
            dialog.by_keyboard.pointer();
        }
    }

    pub(super) fn post_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.publish.as_mut().filter(|d| d.blocker().is_none()) else { return };
        let (seq, number, event) = (dialog.seq, dialog.number, dialog.event);
        let comments: Vec<String> = dialog.chosen().iter().map(|r| r.id.clone()).collect();
        let count = comments.len();
        let body = Some(dialog.summary.read(cx).value().to_string());
        dialog.posting = true;
        dialog.error = None;
        let request = PublishRequest { comments, event, body, dry_run: false };
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || source.publish(&session, request));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                let open = this.publish.as_ref().is_some_and(|d| d.seq == seq);
                match result {
                    Ok(posted) => {
                        if open {
                            this.close_publish(window, cx);
                        }
                        this.review_error = None;
                        this.read_reviews(cx);
                        cx.emit(DiffEvent::Toast(posted_toast(count, number, event, posted.review_url.as_deref())));
                    }
                    Err(error) if open => {
                        if let Some(dialog) = this.publish.as_mut() {
                            (dialog.posting, dialog.error) = (false, Some(error));
                        }
                    }
                    Err(error) => cx.emit(DiffEvent::Toast(post_failed_toast(&error))),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// A row's box and words. The box is a keyboard stop (Space ticks it) and the row takes the shared keyboard mark. The row
    /// reaches 8 px past the text on each side, so the mark never moves the words.
    fn publish_row(&self, index: usize, row: &PublishRow, window: &Window, cx: &mut Context<Self>) -> Div {
        let Some(dialog) = &self.publish else { return div() };
        let posted = dialog.posted(&row.id);
        let id = row.id.clone();
        let selector = format!("diff-publish-row-{index}");
        let marker = if posted { div().size(z(15.0)) } else { ui::filter::checkbox(dialog.ticked.contains(&row.id)) };
        let marked = !posted && dialog.shows_focus(&dialog.row_focus[index], window);
        div()
            .flex()
            .items_start()
            .gap(z(10.0))
            .mx(z(-ROW_REACH))
            .child(
                div()
                    .id(("diff-publish-row", index))
                    .debug_selector(move || selector)
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_start()
                    .gap(z(10.0))
                    .px(z(ROW_REACH))
                    .py(z(3.0))
                    .rounded(z(tokens::radius::SM))
                    .when(!posted, |d| d.track_focus(&dialog.row_focus[index]))
                    .when(marked, ui::keyboard_focus)
                    .when(!posted && !dialog.posting, |d| {
                        d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            this.pointer_used();
                            this.toggle_publish(&id, cx);
                        }))
                    })
                    .child(div().flex_none().mt(z(2.0)).child(marker))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(z(2.0))
                            .child(div().truncate().font_family(ui::mono()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(row.place.clone()))
                            .child(div().line_clamp(2).text_size(z(tokens::text::BODY)).text_color(if posted { c("dim") } else { c("foreground") }).child(row.text.clone())),
                    ),
            )
            .when(posted, |d| d.child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(format!("on #{}", dialog.plan.as_ref().map_or(dialog.number, |p| p.pr.number)))))
    }

    fn publish_section(&self, heading: impl IntoElement, agent: bool, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let dialog = self.publish.as_ref()?;
        let rows: Vec<Div> = dialog.rows.iter().enumerate().filter(|(_, r)| r.agent == agent).map(|(i, r)| self.publish_row(i, r, window, cx)).collect();
        (!rows.is_empty()).then(|| div().flex().flex_col().gap(z(4.0)).child(div().mb(z(3.0)).child(heading)).children(rows))
    }

    fn publish_note(text: String) -> Div {
        let warning = c("warning");
        div()
            .px(z(12.0))
            .py(z(8.0))
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(tokens::tint(warning, Tint::Edge))
            .bg(tokens::tint(warning, Tint::Wash))
            .text_size(z(tokens::text::BODY))
            .text_color(warning)
            .child(text)
    }

    pub(super) fn publish_dialog(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.publish.as_ref()?;
        let keys = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
        let view = cx.entity().downgrade();
        let mine = self.publish_section(ui::section_label("Your comments"), false, window, cx);
        let agents = self.publish_section(
            div()
                .flex()
                .gap(z(5.0))
                .text_size(z(tokens::text::DETAIL))
                .child(div().text_color(c("label")).child("Agent comments"))
                .child(div().text_color(c("dim")).child("-- off unless you pick them")),
            true,
            window,
            cx,
        );
        let event = PublishEvent::ALL.into_iter().enumerate().map(|(i, e)| {
            ui::segment(("diff-publish-event", i), e.label(), None, dialog.event == e).on_click(cx.listener(move |this, _, _, cx| {
                this.pointer_used();
                this.set_publish_event(e, cx);
            }))
        });
        let event_marked = dialog.shows_focus(&dialog.event_focus, window);
        let notes = dialog.plan.as_ref().map(|plan| notes(plan, dialog.chosen_outside())).unwrap_or_default();
        let checking = dialog.planning.then(|| {
            div()
                .flex()
                .items_center()
                .gap(z(8.0))
                .text_size(z(tokens::text::BODY))
                .text_color(c("dim"))
                .child(ui::status_mark::spinner(13.0, c("dim")))
                .child("Checking the comments against the pull request\u{2026}")
        });
        let label = if dialog.posting {
            "Posting\u{2026}".to_owned()
        } else {
            match dialog.chosen().len() {
                0 if dialog.event == PublishEvent::Approve => "Post review".to_owned(),
                0 => "Post comments".to_owned(),
                n => format!("Post {}", plural(n, "comment", "comments")),
            }
        };
        let blocker = dialog.blocker().filter(|_| !dialog.posting && !dialog.planning);
        let post = ui::Button::new("diff-publish-post", label, ui::ButtonKind::Primary)
            .kbd(keys)
            .disabled(dialog.blocker().is_some())
            .when_some(blocker, |b, why| b.tip(why))
            .on_click(cx.listener(|this, _, window, cx| this.post_review(window, cx)));
        let repo = dialog.plan.as_ref().map(|p| p.pr.repo.clone()).filter(|r| !r.is_empty());
        let status = (!notes.is_empty() || checking.is_some()).then(|| div().flex().flex_col().gap(z(8.0)).children(checking).children(notes.into_iter().map(Self::publish_note)));
        let mut shown = ui::Dialog::new("diff-publish", format!("Post review to PR #{}", dialog.number), Icon::ExternalLink)
            .when_some(repo, |d, repo| d.subtitle(repo))
            .child(div().id("diff-publish-list").flex().flex_col().gap(z(16.0)).max_h(z(280.0)).overflow_y_scroll().children(mine).children(agents))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(z(10.0))
                    .child(ui::section_label("Review"))
                    .child(ui::segmented().id("diff-publish-events").track_focus(&dialog.event_focus).when(event_marked, |d| d.border_color(c("focus"))).children(event)),
            )
            .child(ui::text_area(&dialog.summary, format!("{keys} to post, Esc to cancel")));
        if let Some(status) = status {
            shown = shown.child(status);
        }
        Some(
            shown
                .error(dialog.error.as_ref().map(|e| ui::form::error_band(e.message.clone(), Some(e.hint.clone().into()))))
                .actions(ui::Button::new("diff-publish-cancel", "Cancel", ui::ButtonKind::Secondary).on_click(cx.listener(|this, _, window, cx| this.close_publish(window, cx))), post)
                .on_dismiss(move |window, cx| {
                    view.update(cx, |this, cx| this.close_publish(window, cx)).ok();
                })
                .into_any_element(),
        )
    }
}
