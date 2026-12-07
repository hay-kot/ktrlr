//! The risk dialog: what a recycle or delete of a session's checkout would
//! lose. A person's Recycle or Delete opens it at once, loading; the window
//! asks the daemon (`session.risk`) and fills it in. It also opens when the
//! daemon refuses a command with a `conflict` whose `detail` is the risk. The
//! person's confirm after seeing work at risk runs the command with `force`.

use crate::ui::tokens;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::Value;
use std::time::Duration;

use crate::settings::{self, color as c, z};
use crate::ui::{Button, ButtonKind, Dialog, Icon, form::error_band};

const LIST_MAX_HEIGHT: f32 = 132.0;
/// The loading row is as tall as a short list, so the dialog moves little when the lists arrive.
const LOADING_HEIGHT: f32 = 56.0;
const SPINNER: &[u8] = include_bytes!("../assets/sessions/spinner.svg");

#[derive(Debug, PartialEq)]
pub enum SessionRiskEvent {
    Cancel,
    /// Run the command again with `force`.
    Confirm,
}

/// The command a risk dialog guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    Recycle,
    Delete,
}

impl Lifecycle {
    pub fn from_command(name: &str) -> Option<Lifecycle> {
        match name {
            "session.recycle" => Some(Lifecycle::Recycle),
            "session.delete" => Some(Lifecycle::Delete),
            _ => None,
        }
    }

    pub fn command(self) -> &'static str {
        match self {
            Lifecycle::Recycle => "session.recycle",
            Lifecycle::Delete => "session.delete",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Lifecycle::Recycle => "Recycle session?",
            Lifecycle::Delete => "Delete session?",
        }
    }

    fn confirm_label(self, at_risk: bool) -> &'static str {
        match (self, at_risk) {
            (Lifecycle::Recycle, false) => "Recycle",
            (Lifecycle::Recycle, true) => "Recycle anyway",
            (Lifecycle::Delete, false) => "Delete",
            (Lifecycle::Delete, true) => "Delete anyway",
        }
    }
}

/// What the daemon says is at risk, from `error.data.detail`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Risk {
    /// Whether the checkout belongs to the session (a delete removes it); None when the daemon did not say.
    pub owned: Option<bool>,
    pub branch: Option<String>,
    /// `git status --porcelain` lines.
    pub dirty: Vec<String>,
    /// `git log --oneline` lines.
    pub unpushed: Vec<String>,
    /// Why nothing can be at risk: the session has no checkout.
    pub reason: Option<String>,
}

/// One list in the dialog body.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub title: String,
    pub lines: Vec<String>,
}

impl Risk {
    pub fn from_detail(detail: &Value) -> Risk {
        let lines = |key: &str| {
            detail[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        Risk {
            owned: detail["owned"].as_bool(),
            branch: detail["branch"]
                .as_str()
                .filter(|b| !b.is_empty())
                .map(str::to_owned),
            dirty: lines("dirty"),
            unpushed: lines("unpushed"),
            reason: detail["reason"].as_str().map(str::to_owned),
        }
    }

    /// Nothing to lose: no changed files and no unpushed commits.
    pub fn is_empty(&self) -> bool {
        self.dirty.is_empty() && self.unpushed.is_empty()
    }

    /// The lists to show: only those with something in them.
    pub fn sections(&self) -> Vec<Section> {
        [
            ("Changed files", &self.dirty),
            ("Unpushed commits", &self.unpushed),
        ]
        .into_iter()
        .filter(|(_, lines)| !lines.is_empty())
        .map(|(title, lines)| Section {
            title: format!("{title} ({})", lines.len()),
            lines: lines.clone(),
        })
        .collect()
    }
}

/// The risk a refused recycle or delete carries; None for any other failure.
pub fn risk_of(error: &RpcError) -> Option<Risk> {
    if error.kind() != ErrorKind::Conflict {
        return None;
    }
    error.data.detail.as_ref().map(Risk::from_detail)
}

/// What the dialog knows so far.
#[derive(Clone, Debug, PartialEq)]
pub enum RiskState {
    /// The daemon is still checking the checkout.
    Loading,
    Ready(Risk),
    /// The check failed. The person can cancel; confirming stays off.
    Failed(String),
}

pub struct SessionRisk {
    lifecycle: Lifecycle,
    session: String,
    owned: bool,
    state: RiskState,
    focus: FocusHandle,
    _keys: Subscription,
}

impl EventEmitter<SessionRiskEvent> for SessionRisk {}

impl SessionRisk {
    pub fn new(lifecycle: Lifecycle, session: String, risk: Risk, cx: &mut Context<Self>) -> Self {
        Self::with_state(lifecycle, session, RiskState::Ready(risk), cx)
    }

    /// Open before the risk is known; `set_risk` or `set_failed` finishes it.
    pub fn loading(lifecycle: Lifecycle, session: String, cx: &mut Context<Self>) -> Self {
        Self::with_state(lifecycle, session, RiskState::Loading, cx)
    }

    fn with_state(
        lifecycle: Lifecycle,
        session: String,
        state: RiskState,
        cx: &mut Context<Self>,
    ) -> Self {
        let weak = cx.entity().downgrade();
        // The window's other key handlers must not see Esc or Enter while this is open.
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            let k = &event.keystroke;
            if let Some(answer) = key_answer(&k.key, &k.modifiers) {
                weak.update(cx, |this, cx| this.answer(answer, cx)).ok();
                cx.stop_propagation();
            }
        });
        SessionRisk {
            lifecycle,
            session,
            owned: true,
            state,
            focus: cx.focus_handle(),
            _keys: keys,
        }
    }

    pub fn is_loading(&self) -> bool {
        self.state == RiskState::Loading
    }

    pub fn set_risk(&mut self, risk: Risk, cx: &mut Context<Self>) {
        self.owned = risk.owned.unwrap_or(true);
        self.state = RiskState::Ready(risk);
        cx.notify();
    }

    pub fn set_failed(&mut self, message: String, cx: &mut Context<Self>) {
        self.state = RiskState::Failed(message);
        cx.notify();
    }

    #[cfg(test)]
    pub fn state(&self) -> &RiskState {
        &self.state
    }

    /// Whether the person saw work at risk, so the command must run with `force`.
    pub fn needs_force(&self) -> bool {
        matches!(&self.state, RiskState::Ready(risk) if !risk.is_empty())
    }

    pub fn can_confirm(&self) -> bool {
        matches!(self.state, RiskState::Ready(_))
    }

    /// Enter is the primary action, which stays off until the risk is known.
    fn answer(&mut self, event: SessionRiskEvent, cx: &mut Context<Self>) {
        if event == SessionRiskEvent::Confirm && !self.can_confirm() {
            return;
        }
        cx.emit(event);
    }

    fn checking(&self) -> Stateful<Div> {
        div()
            .id("session-risk-loading")
            .h(z(LOADING_HEIGHT))
            .px(z(10.0))
            .flex()
            .items_center()
            .gap(z(8.0))
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(c("border"))
            .bg(c("background"))
            .text_size(z(tokens::text::BODY))
            .text_color(c("dim"))
            .child(
                svg()
                    .data(SPINNER)
                    .size(z(14.0))
                    .flex_none()
                    .text_color(c("dim"))
                    .with_timed_transformation(
                        TimedTransformation::rotation(
                            Duration::from_millis(900),
                            Transformation::default(),
                        )
                        .with_max_fps(30.0),
                    ),
            )
            .child("Checking for unsaved work\u{2026}")
    }

    fn all_clear(&self, risk: &Risk) -> Div {
        if risk.reason.is_some() {
            return div().text_size(z(tokens::text::BODY)).text_color(c("muted")).child("A chat has no checkout. Its workspace folder is kept, only the session is forgotten.");
        }
        let line = match (self.lifecycle, self.owned) {
            (Lifecycle::Delete, false) => {
                "No uncommitted or unpushed work. Its folder is kept, only the session is forgotten."
            }
            (Lifecycle::Delete, true) => {
                "No uncommitted or unpushed work. Its checkout is removed."
            }
            (Lifecycle::Recycle, _) => "No uncommitted or unpushed work.",
        };
        div()
            .text_size(z(tokens::text::BODY))
            .text_color(c("muted"))
            .child(line)
    }

    fn list(section: &Section, id: usize) -> Div {
        let mono = settings::get().font_family.clone();
        div()
            .flex()
            .flex_col()
            .gap(z(6.0))
            .child(
                div()
                    .text_size(z(tokens::text::BODY))
                    .text_color(c("muted"))
                    .child(section.title.clone()),
            )
            .child(
                div()
                    .id(SharedString::from(format!("session-risk-list-{id}")))
                    .max_h(z(LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .px(z(10.0))
                    .py(z(8.0))
                    .rounded(z(tokens::radius::LG))
                    .border_1()
                    .border_color(c("border"))
                    .bg(c("background"))
                    .font_family(mono)
                    .text_size(z(tokens::text::BODY))
                    .text_color(c("foreground"))
                    .children(
                        section
                            .lines
                            .iter()
                            .map(|line| div().py(z(1.0)).whitespace_nowrap().child(line.clone())),
                    ),
            )
    }
}

impl Render for SessionRisk {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        let weak = cx.entity().downgrade();
        let lifecycle = self.lifecycle;
        let branch = match &self.state {
            RiskState::Ready(risk) => risk.branch.clone(),
            _ => None,
        };
        // Both end the session's terminals and can drop its checkout.
        let mut dialog = Dialog::new("session-risk-panel", lifecycle.title(), Icon::Ban)
            .danger(true)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(z(6.0))
                    .child(
                        div()
                            .text_size(z(tokens::text::FIELD))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c("foreground"))
                            .child(self.session.clone()),
                    )
                    .when_some(branch, |d, branch| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(z(6.0))
                                .text_size(z(tokens::text::BODY))
                                .text_color(c("muted"))
                                .child("Branch")
                                .child(
                                    div()
                                        .font_family(settings::get().font_family.clone())
                                        .text_color(c("foreground"))
                                        .child(branch),
                                ),
                        )
                    }),
            );
        let mut at_risk = false;
        let mut error = None;
        match &self.state {
            RiskState::Loading => dialog = dialog.child(self.checking()),
            RiskState::Failed(message) => error = Some(message.clone()),
            RiskState::Ready(risk) => {
                at_risk = !risk.is_empty();
                if at_risk {
                    for (i, section) in risk.sections().iter().enumerate() {
                        dialog = dialog.child(Self::list(section, i));
                    }
                } else {
                    dialog = dialog.child(self.all_clear(risk));
                }
            }
        }
        div()
            .id("session-risk")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .child(
                dialog
                    .error(error.map(|message| {
                        error_band(
                            message,
                            Some("The check failed. Cancel and try again.".into()),
                        )
                    }))
                    .actions(
                        Button::new("session-risk-cancel", "Cancel", ButtonKind::Secondary)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionRiskEvent::Cancel))),
                        Button::new(
                            "session-risk-confirm",
                            lifecycle.confirm_label(at_risk),
                            ButtonKind::Primary,
                        )
                        .kbd("\u{21b5}")
                        .disabled(!self.can_confirm())
                        .on_click(
                            cx.listener(|this, _, _, cx| {
                                this.answer(SessionRiskEvent::Confirm, cx)
                            }),
                        ),
                    )
                    .on_dismiss(move |_, cx| {
                        weak.update(cx, |_, cx| cx.emit(SessionRiskEvent::Cancel))
                            .ok();
                    }),
            )
    }
}

/// Esc cancels and Enter takes the primary action, as in every dialog (hc-ikq30o6j).
fn key_answer(key: &str, modifiers: &Modifiers) -> Option<SessionRiskEvent> {
    crate::ui::dialog::key_answer(key, modifiers, false).map(|answer| match answer {
        crate::ui::dialog::Answer::Cancel => SessionRiskEvent::Cancel,
        crate::ui::dialog::Answer::Confirm => SessionRiskEvent::Confirm,
    })
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{
        ErrorKind, Lifecycle, Risk, RpcError, Section, SessionRiskEvent, key_answer, risk_of,
    };
    use serde_json::json;

    #[test]
    fn esc_cancels_and_enter_takes_the_primary_action() {
        assert_eq!(
            key_answer("escape", &gpui::Modifiers::default()),
            Some(SessionRiskEvent::Cancel)
        );
        assert_eq!(
            key_answer("enter", &gpui::Modifiers::default()),
            Some(SessionRiskEvent::Confirm)
        );
        assert_eq!(
            key_answer(
                "enter",
                &gpui::Modifiers {
                    control: true,
                    ..Default::default()
                }
            ),
            None
        );
        assert_eq!(key_answer("a", &gpui::Modifiers::default()), None);
    }

    #[test]
    fn a_chats_answer_is_nothing_at_risk_with_its_reason() {
        let risk = Risk::from_detail(
            &json!({ "session": "c-1", "owned": false, "branch": null, "dirty": [], "unpushed": [], "reason": "a chat has no checkout" }),
        );
        assert!(risk.is_empty());
        assert_eq!(
            (risk.owned, risk.reason.as_deref()),
            (Some(false), Some("a chat has no checkout"))
        );
    }

    #[test]
    fn the_risk_is_read_from_the_conflict_detail() {
        let detail = json!({ "session": "s-1", "owned": true, "branch": "feat/x", "dirty": ["?? new.txt", " M src/lib.rs"], "unpushed": ["fe4c6dc fix menu"] });
        let error = RpcError::new(ErrorKind::Conflict, "has work at risk").detail(detail);
        let risk = risk_of(&error).unwrap();
        assert_eq!(risk.branch.as_deref(), Some("feat/x"));
        assert_eq!(risk.dirty, ["?? new.txt", " M src/lib.rs"]);
        assert_eq!(risk.unpushed, ["fe4c6dc fix menu"]);
    }

    #[test]
    fn only_a_conflict_with_detail_opens_the_dialog() {
        assert!(risk_of(&RpcError::new(ErrorKind::Conflict, "not stopped")).is_none());
        assert!(
            risk_of(
                &RpcError::new(ErrorKind::NotFound, "no session").detail(json!({ "dirty": ["x"] }))
            )
            .is_none()
        );
    }

    #[test]
    fn sections_list_only_what_is_at_risk_with_counts() {
        let risk = Risk::from_detail(&json!({ "branch": null, "dirty": ["?? a"], "unpushed": [] }));
        assert_eq!(risk.branch, None);
        assert_eq!(
            risk.sections(),
            [Section {
                title: "Changed files (1)".into(),
                lines: vec!["?? a".into()]
            }]
        );
        let both = Risk::from_detail(
            &json!({ "branch": "b", "dirty": ["?? a", "?? b"], "unpushed": ["abc msg"] }),
        );
        let titles: Vec<_> = both.sections().into_iter().map(|s| s.title).collect();
        assert_eq!(titles, ["Changed files (2)", "Unpushed commits (1)"]);
    }

    #[test]
    fn the_dialog_belongs_to_recycle_and_delete_only() {
        assert_eq!(
            Lifecycle::from_command("session.recycle"),
            Some(Lifecycle::Recycle)
        );
        assert_eq!(
            Lifecycle::from_command("session.delete"),
            Some(Lifecycle::Delete)
        );
        assert_eq!(Lifecycle::from_command("session.stop"), None);
        assert_eq!(Lifecycle::Delete.command(), "session.delete");
    }
}
