//! Run an action of `actions.yml` that asks first: its inputs (text, select, multiline) and, for a launch-session action,
//! the machine that starts the session. Built from the same dialog and fields as New Session. Enter runs (Cmd/Ctrl+Enter in
//! a text area), Esc cancels. The window turns Run into `action.run`.

use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextareaState};
use serde_json::{Map, Value};

use crate::actions::{Action, LAUNCH_SESSION, Subject, check_inputs};
use crate::daemon::LOCAL_MACHINE;
use crate::ui::form::{error_band, form_field, text_area_field, text_field};
use crate::ui::{Button, ButtonKind, Dialog, Icon, Select, SelectEvent, SelectItem, dialog};

#[derive(Clone, Debug, PartialEq)]
pub enum ActionDialogEvent {
    Cancel,
    Run {
        inputs: Map<String, Value>,
        run_on: Option<String>,
    },
}

enum Field {
    Text(Entity<InputState>),
    Area(Entity<TextareaState>),
    Pick(Entity<Select>),
}

impl Field {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Field::Text(s) => s.read(cx).focus_handle(cx),
            Field::Area(s) => s.read(cx).focus_handle(cx),
            Field::Pick(s) => s.read(cx).focus_handle().clone(),
        }
    }

    fn value(&self, cx: &App) -> String {
        match self {
            Field::Text(s) => s.read(cx).value().to_string(),
            Field::Area(s) => s.read(cx).value().to_string(),
            Field::Pick(s) => s
                .read(cx)
                .selected()
                .map(|i| i.value.to_string())
                .unwrap_or_default(),
        }
    }
}

pub struct ActionDialog {
    action: Action,
    subject: Subject,
    fields: Vec<Field>,
    /// The machine picker of an item's launch-session action, while other machines are known. A session's action starts its session on
    /// the session's machine.
    machine: Option<Entity<Select>>,
    error: Option<String>,
    focus: FocusHandle,
    opened: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ActionDialogEvent> for ActionDialog {}

impl ActionDialog {
    /// `machines` are the linked machines as `machine.list` has them; `local` is added first.
    pub fn new(
        action: Action,
        subject: Subject,
        machines: &[Value],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        let mut fields = Vec::new();
        for input in &action.inputs {
            let default = input.default.clone().unwrap_or_default();
            let placeholder = input.placeholder.clone().unwrap_or_default();
            let field = match input.kind.as_str() {
                "select" => {
                    let select = cx.new(|cx| {
                        let mut select = Select::new(
                            SharedString::from(format!("action-input-{}", input.name)),
                            window,
                            cx,
                        );
                        let items: Vec<SelectItem> = input
                            .options
                            .iter()
                            .map(|o| SelectItem::new(o.clone(), o.clone()))
                            .collect();
                        let chosen = items.iter().find(|i| i.value.as_ref() == default).cloned();
                        select.set_items(items, cx);
                        select.set_selected(chosen, cx);
                        select.set_placeholder(
                            if placeholder.is_empty() {
                                "Choose".to_owned()
                            } else {
                                placeholder.clone()
                            },
                            cx,
                        );
                        select
                    });
                    subscriptions.push(cx.subscribe(&select, |this, _, _: &SelectEvent, cx| {
                        this.error = None;
                        cx.notify();
                    }));
                    Field::Pick(select)
                }
                "multiline" => {
                    let area = cx.new(|cx| {
                        let mut state = TextareaState::new(window, cx)
                            .placeholder(placeholder.clone())
                            .rows(4);
                        state.set_value(default.clone(), window, cx);
                        state
                    });
                    subscriptions.push(cx.subscribe(&area, |this, _, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.error = None;
                            cx.notify();
                        }
                    }));
                    Field::Area(area)
                }
                _ => {
                    let text = cx.new(|cx| {
                        let mut state =
                            InputState::new(window, cx).placeholder(placeholder.clone());
                        state.set_value(default.clone(), window, cx);
                        state
                    });
                    subscriptions.push(cx.subscribe(&text, |this, _, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.error = None;
                            cx.notify();
                        }
                    }));
                    Field::Text(text)
                }
            };
            fields.push(field);
        }
        // As in New Session: with no other machine there is nothing to pick, and the session starts here.
        let items = crate::new_session::machine_items(machines);
        let machine = (action.kind == LAUNCH_SESSION
            && matches!(subject, Subject::Item(_))
            && items.len() > 1)
            .then(|| {
                cx.new(|cx| {
                    let mut select = Select::new("action-machine", window, cx);
                    let local = items
                        .iter()
                        .find(|i| i.value.as_ref() == LOCAL_MACHINE)
                        .cloned();
                    select.set_items(items, cx);
                    select.set_selected(local, cx);
                    select
                })
            });
        let weak = cx.entity().downgrade();
        // The inputs take Tab, Enter and Esc as their own actions, so the dialog's keys run ahead of them.
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            if weak
                .update(cx, |this, cx| {
                    this.on_keystroke(&event.keystroke, window, cx)
                })
                .unwrap_or(false)
            {
                cx.stop_propagation();
            }
        }));
        ActionDialog {
            action,
            subject,
            fields,
            machine,
            error: None,
            focus: cx.focus_handle(),
            opened: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn subject(&self) -> &Subject {
        &self.subject
    }

    pub fn action(&self) -> &Action {
        &self.action
    }

    fn selects(&self) -> Vec<Entity<Select>> {
        self.fields
            .iter()
            .filter_map(|f| {
                if let Field::Pick(s) = f {
                    Some(s.clone())
                } else {
                    None
                }
            })
            .chain(self.machine.clone())
            .collect()
    }

    fn handles(&self, cx: &App) -> Vec<FocusHandle> {
        self.fields
            .iter()
            .map(|f| f.focus_handle(cx))
            .chain(
                self.machine
                    .as_ref()
                    .map(|m| m.read(cx).focus_handle().clone()),
            )
            .collect()
    }

    fn in_text_area(&self, window: &Window, cx: &App) -> bool {
        self.fields
            .iter()
            .any(|f| matches!(f, Field::Area(_)) && f.focus_handle(cx).is_focused(window))
    }

    fn on_keystroke(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.focus.contains_focused(window, cx) {
            return false;
        }
        let m = keystroke.modifiers;
        if keystroke.key == "tab" && !m.platform && !m.control && !m.alt {
            self.move_focus(m.shift, window, cx);
            return true;
        }
        for select in self.selects() {
            if select.update(cx, |s, cx| s.handle_key(keystroke, window, cx)) {
                return true;
            }
        }
        match dialog::key_answer(&keystroke.key, &m, self.in_text_area(window, cx)) {
            Some(dialog::Answer::Cancel) => cx.emit(ActionDialogEvent::Cancel),
            Some(dialog::Answer::Confirm) => self.run(cx),
            None => return false,
        }
        true
    }

    fn move_focus(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        for select in self.selects() {
            select.update(cx, |s, cx| s.close(window, cx));
        }
        let handles = self.handles(cx);
        if handles.is_empty() {
            return;
        }
        let at = handles.iter().position(|h| h.contains_focused(window, cx));
        let next = match at {
            Some(at) if backwards => (at + handles.len() - 1) % handles.len(),
            Some(at) => (at + 1) % handles.len(),
            None => 0,
        };
        handles[next].focus(window, cx);
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        let values: Vec<(String, String)> = self
            .action
            .inputs
            .iter()
            .zip(&self.fields)
            .map(|(input, field)| (input.name.clone(), field.value(cx)))
            .collect();
        match check_inputs(&self.action.inputs, &values) {
            Ok(inputs) => {
                let run_on = self
                    .machine
                    .as_ref()
                    .and_then(|m| m.read(cx).selected().map(|i| i.value.to_string()));
                cx.emit(ActionDialogEvent::Run { inputs, run_on });
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }
}

impl Render for ActionDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.opened {
            self.opened = true;
            if let Some(first) = self.handles(cx).first() {
                first.focus(window, cx);
            } else {
                self.focus.focus(window, cx);
            }
        }
        let mut panel = Dialog::new(
            "action-dialog-panel",
            self.action.label.clone(),
            if self.action.kind == LAUNCH_SESSION {
                Icon::Play
            } else {
                Icon::Terminal
            },
        );
        for (input, field) in self.action.inputs.iter().zip(&self.fields) {
            let focused = field.focus_handle(cx).is_focused(window);
            let optional = !input.required;
            let body = match field {
                Field::Text(state) => {
                    state.update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
                    text_field(input.label.clone(), optional, state, focused)
                }
                Field::Area(state) => {
                    text_area_field(input.label.clone(), optional, state, focused, 110.0)
                }
                Field::Pick(select) => form_field(input.label.clone(), optional, select.clone()),
            };
            panel = panel.child(
                div()
                    .id(SharedString::from(format!("action-field-{}", input.name)))
                    .child(body),
            );
        }
        if let Some(machine) = &self.machine {
            panel = panel.child(form_field("Machine", false, machine.clone()));
        }
        let key = if self.in_text_area(window, cx) {
            if cfg!(target_os = "macos") {
                "\u{2318}\u{21b5}"
            } else {
                "Ctrl \u{21b5}"
            }
        } else {
            "\u{21b5}"
        };
        let weak = cx.entity().downgrade();
        div()
            .id("action-dialog")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .child(
                panel
                    .error(self.error.clone().map(|e| error_band(e, None)))
                    .actions(
                        Button::new("action-dialog-cancel", "Cancel", ButtonKind::Secondary)
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(ActionDialogEvent::Cancel)),
                            ),
                        Button::new("action-dialog-run", "Run", ButtonKind::Primary)
                            .kbd(key)
                            .on_click(cx.listener(|this, _, _, cx| this.run(cx))),
                    )
                    .on_dismiss(move |_, cx| {
                        weak.update(cx, |_, cx| cx.emit(ActionDialogEvent::Cancel))
                            .ok();
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    // Not `gpui::*`: it brings gpui's `test` attribute, which makes `#[gpui::test]` expand into itself.
    use gpui::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
        Subscription, TestAppContext, Window, div,
    };
    use serde_json::json;

    use super::{ActionDialog, ActionDialogEvent};
    use crate::actions::Action;

    struct Host(Entity<ActionDialog>, #[allow(dead_code)] Subscription);
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    #[gpui::test]
    fn enter_names_a_missing_required_input_then_runs_with_the_typed_values_and_the_machine(
        cx: &mut TestAppContext,
    ) {
        cx.update(ktrlr_shell::init);
        let action = Action::from_row(&json!({
            "id": "work-on", "label": "Work on it", "type": "launch-session",
            "inputs": [{"name": "branch", "label": "Branch", "type": "text", "required": true}],
        }))
        .unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        let seen = events.clone();
        let machines = vec![json!({ "name": "box", "link": "connected" })];
        let (host, cx) = cx.add_window_view(|window, cx| {
            let dialog = cx.new(|cx| {
                ActionDialog::new(
                    action,
                    crate::actions::Subject::Item("box/i-1".into()),
                    &machines,
                    window,
                    cx,
                )
            });
            let subscription = cx.subscribe(&dialog, move |_, _, event: &ActionDialogEvent, _| {
                seen.borrow_mut().push(event.clone())
            });
            Host(dialog, subscription)
        });
        cx.run_until_parked();

        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(
            events.borrow().is_empty(),
            "nothing runs without the required input"
        );
        let dialog = cx.read(|cx| host.read(cx).0.clone());
        assert_eq!(
            cx.read(|cx| dialog.read(cx).error.clone()).as_deref(),
            Some("Branch is required")
        );

        cx.simulate_input("fix-auth");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let inputs = [("branch".to_owned(), json!("fix-auth"))]
            .into_iter()
            .collect();
        assert_eq!(
            *events.borrow(),
            [ActionDialogEvent::Run {
                inputs,
                run_on: Some("local".into())
            }],
            "a launch starts on this computer unless the person picks another"
        );
    }
}
