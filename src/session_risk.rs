//! The risk dialog: what a recycle or delete of a session's checkout would
//! lose. The window opens it when the daemon refuses the command with a
//! `conflict` whose `detail` is the risk, and runs the command again with
//! `force` when the person confirms.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::Value;

use crate::settings::{self, color as c, z};
use crate::ui::{Button, ButtonKind, Dialog, Icon};

const LIST_MAX_HEIGHT: f32 = 132.0;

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

    fn confirm_label(self) -> &'static str {
        match self {
            Lifecycle::Recycle => "Recycle anyway",
            Lifecycle::Delete => "Delete anyway",
        }
    }
}

/// What the daemon says is at risk, from `error.data.detail`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Risk {
    pub branch: Option<String>,
    /// `git status --porcelain` lines.
    pub dirty: Vec<String>,
    /// `git log --oneline` lines.
    pub unpushed: Vec<String>,
}

/// One list in the dialog body.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub title: String,
    pub lines: Vec<String>,
}

impl Risk {
    pub fn from_detail(detail: &Value) -> Risk {
        let lines = |key: &str| detail[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        Risk {
            branch: detail["branch"].as_str().filter(|b| !b.is_empty()).map(str::to_owned),
            dirty: lines("dirty"),
            unpushed: lines("unpushed"),
        }
    }

    /// The lists to show: only those with something in them.
    pub fn sections(&self) -> Vec<Section> {
        [("Changed files", &self.dirty), ("Unpushed commits", &self.unpushed)]
            .into_iter()
            .filter(|(_, lines)| !lines.is_empty())
            .map(|(title, lines)| Section { title: format!("{title} ({})", lines.len()), lines: lines.clone() })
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

pub struct SessionRisk {
    lifecycle: Lifecycle,
    session: String,
    risk: Risk,
    focus: FocusHandle,
    _keys: Subscription,
}

impl EventEmitter<SessionRiskEvent> for SessionRisk {}

impl SessionRisk {
    pub fn new(lifecycle: Lifecycle, session: String, risk: Risk, cx: &mut Context<Self>) -> Self {
        let weak = cx.entity().downgrade();
        // The window's other key handlers must not see Esc or Enter while this is open.
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            let k = &event.keystroke;
            if let Some(answer) = key_answer(&k.key, k.modifiers.modified()) {
                weak.update(cx, |_, cx| cx.emit(answer)).ok();
                cx.stop_propagation();
            }
        });
        SessionRisk { lifecycle, session, risk, focus: cx.focus_handle(), _keys: keys }
    }

    fn list(section: &Section, id: usize) -> Div {
        let mono = settings::get().font_family.clone();
        div()
            .flex()
            .flex_col()
            .gap(z(6.0))
            .child(div().text_size(z(12.0)).text_color(c("muted")).child(section.title.clone()))
            .child(
                div()
                    .id(SharedString::from(format!("session-risk-list-{id}")))
                    .max_h(z(LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .px(z(10.0))
                    .py(z(8.0))
                    .rounded(z(8.0))
                    .border_1()
                    .border_color(c("border"))
                    .bg(c("background"))
                    .font_family(mono)
                    .text_size(z(12.0))
                    .text_color(c("foreground"))
                    .children(section.lines.iter().map(|line| div().py(z(1.0)).whitespace_nowrap().child(line.clone()))),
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
        let mut dialog = Dialog::new("session-risk-panel", lifecycle.title(), Icon::Ban).child(
            div()
                .flex()
                .flex_col()
                .gap(z(6.0))
                .child(div().text_size(z(13.0)).font_weight(FontWeight::MEDIUM).text_color(c("foreground")).child(self.session.clone()))
                .when_some(self.risk.branch.clone(), |d, branch| {
                    d.child(div().flex().items_center().gap(z(6.0)).text_size(z(12.0)).text_color(c("muted")).child("Branch").child(div().font_family(settings::get().font_family.clone()).text_color(c("foreground")).child(branch)))
                }),
        );
        for (i, section) in self.risk.sections().iter().enumerate() {
            dialog = dialog.child(Self::list(section, i));
        }
        div().id("session-risk").absolute().inset_0().track_focus(&self.focus).child(
            dialog
                .actions(
                    Button::new("session-risk-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(SessionRiskEvent::Cancel))),
                    Button::new("session-risk-confirm", lifecycle.confirm_label(), ButtonKind::Primary).kbd("\u{21b5}").grow().on_click(cx.listener(|_, _, _, cx| cx.emit(SessionRiskEvent::Confirm))),
                )
                .on_dismiss(move |_, cx| {
                    weak.update(cx, |_, cx| cx.emit(SessionRiskEvent::Cancel)).ok();
                }),
        )
    }
}

/// Esc cancels and Enter takes the primary action, as in every dialog (hc-ikq30o6j).
fn key_answer(key: &str, modified: bool) -> Option<SessionRiskEvent> {
    match (key, modified) {
        ("escape", false) => Some(SessionRiskEvent::Cancel),
        ("enter", false) => Some(SessionRiskEvent::Confirm),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{ErrorKind, Lifecycle, Risk, RpcError, Section, SessionRiskEvent, key_answer, risk_of};
    use serde_json::json;

    #[test]
    fn esc_cancels_and_enter_takes_the_primary_action() {
        assert_eq!(key_answer("escape", false), Some(SessionRiskEvent::Cancel));
        assert_eq!(key_answer("enter", false), Some(SessionRiskEvent::Confirm));
        assert_eq!(key_answer("enter", true), None);
        assert_eq!(key_answer("a", false), None);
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
        assert!(risk_of(&RpcError::new(ErrorKind::NotFound, "no session").detail(json!({ "dirty": ["x"] }))).is_none());
    }

    #[test]
    fn sections_list_only_what_is_at_risk_with_counts() {
        let risk = Risk::from_detail(&json!({ "branch": null, "dirty": ["?? a"], "unpushed": [] }));
        assert_eq!(risk.branch, None);
        assert_eq!(risk.sections(), [Section { title: "Changed files (1)".into(), lines: vec!["?? a".into()] }]);
        let both = Risk::from_detail(&json!({ "branch": "b", "dirty": ["?? a", "?? b"], "unpushed": ["abc msg"] }));
        let titles: Vec<_> = both.sections().into_iter().map(|s| s.title).collect();
        assert_eq!(titles, ["Changed files (2)", "Unpushed commits (1)"]);
    }

    #[test]
    fn the_dialog_belongs_to_recycle_and_delete_only() {
        assert_eq!(Lifecycle::from_command("session.recycle"), Some(Lifecycle::Recycle));
        assert_eq!(Lifecycle::from_command("session.delete"), Some(Lifecycle::Delete));
        assert_eq!(Lifecycle::from_command("session.stop"), None);
        assert_eq!(Lifecycle::Delete.command(), "session.delete");
    }
}
