//! The name of a new workflow, inbox or folder, asked on one dialog. A create flow
//! on an app that knows more than one machine adds the machine picker below the name (default: this
//! computer, a machine that is not connected is listed faded). With only this computer there is no
//! picker. Enter saves, Esc cancels, and the window turns the answer into the daemon's write.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState};
use serde_json::Value;

use crate::daemon::LOCAL_MACHINE;
use crate::new_session::machine_items;
use crate::ui::form::{error_band, form_field, text_field};
use crate::ui::{Button, ButtonKind, Dialog, Icon, Select, SelectEvent, SelectItem};

/// What the dialog asks and how it words it.
pub struct CreateSpec {
    pub title: String,
    pub icon: Icon,
    /// The field's label, and the noun of "A <noun> needs a name".
    pub label: &'static str,
    pub value: String,
    pub placeholder: String,
    /// The machine picker's rows. Empty: no picker, the caller already knows the machine.
    pub machines: Vec<SelectItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CreateDialogEvent {
    Cancel,
    /// `machine` is Some only when the dialog showed the picker.
    Submit {
        name: String,
        machine: Option<String>,
    },
}

pub struct CreateDialog {
    noun: &'static str,
    title: SharedString,
    icon: Icon,
    name: Entity<InputState>,
    picker: Option<Entity<Select>>,
    machine: String,
    error: Option<String>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CreateDialogEvent> for CreateDialog {}

/// The machine picker's rows for a create flow: empty while this computer is the only machine the app knows,
/// where a picker could never apply.
pub fn machine_choices(linked: &[Value]) -> Vec<SelectItem> {
    let items = machine_items(linked);
    if items.len() > 1 { items } else { Vec::new() }
}

impl CreateDialog {
    pub fn new(spec: CreateSpec, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let value = spec.value;
        let name = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(spec.placeholder);
            state.set_value(value, window, cx);
            state
        });
        let picker = (!spec.machines.is_empty()).then(|| {
            cx.new(|cx| {
                let mut select = Select::new("name-dialog-machine", window, cx);
                select.set_leading_icon(Some(Icon::Terminal));
                select.set_items(spec.machines.clone(), cx);
                select.set_selected(
                    spec.machines
                        .iter()
                        .find(|m| m.value == LOCAL_MACHINE)
                        .cloned(),
                    cx,
                );
                select
            })
        });
        let mut subscriptions = vec![cx.subscribe_in(
            &name,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.submit(cx),
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                _ => {}
            },
        )];
        if let Some(picker) = &picker {
            subscriptions.push(
                cx.subscribe(picker, |this, _, SelectEvent::Change(item), cx| {
                    this.machine = item.value.to_string();
                    cx.notify();
                }),
            );
        }
        let weak = cx.entity().downgrade();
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
        CreateDialog {
            noun: spec.label,
            title: spec.title.into(),
            icon: spec.icon,
            name,
            picker,
            machine: LOCAL_MACHINE.to_owned(),
            error: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    #[cfg(test)]
    pub fn has_picker(&self) -> bool {
        self.picker.is_some()
    }

    #[cfg(test)]
    pub fn type_name(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name
            .update(cx, |s, cx| s.set_value(text.to_owned(), window, cx));
    }

    #[cfg(test)]
    pub fn choose_machine(&mut self, machine: &str) {
        self.machine = machine.to_owned();
    }

    #[cfg(test)]
    pub fn submit_now(&mut self, cx: &mut Context<Self>) {
        self.submit(cx);
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.error = Some(format!("A {} needs a name", self.noun));
            return cx.notify();
        }
        cx.emit(CreateDialogEvent::Submit {
            name,
            machine: self.picker.is_some().then(|| self.machine.clone()),
        });
    }

    /// Esc closes unless the picker's list is open (it closes first), and Tab moves between the name and the picker.
    fn on_keystroke(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(picker) = self.picker.clone() {
            if picker.update(cx, |s, cx| s.handle_key(keystroke, window, cx)) {
                return true;
            }
            let m = keystroke.modifiers;
            if keystroke.key == "tab" && !m.platform && !m.control && !m.alt {
                let in_picker = picker.read(cx).has_focus(window, cx);
                if in_picker {
                    self.name.update(cx, |s, cx| s.focus(window, cx));
                } else {
                    let handle = picker.read(cx).focus_handle().clone();
                    window.focus(&handle, cx);
                }
                return true;
            }
        }
        if keystroke.key == "escape" && !keystroke.modifiers.modified() {
            cx.emit(CreateDialogEvent::Cancel);
            return true;
        }
        false
    }
}

impl Render for CreateDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.name
            .update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
        if !self.focus.contains_focused(window, cx) {
            // Selected after the focus, which puts the caret back at the end.
            self.name.update(cx, |s, cx| {
                s.focus(window, cx);
                s.select_all(window, cx);
            });
        }
        let name_focused = self.name.read(cx).focus_handle(cx).is_focused(window);
        let weak = cx.entity().downgrade();
        div()
            .id("name-dialog")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .child(
                Dialog::new("name-dialog-panel", self.title.clone(), self.icon)
                    .child(text_field("Name", false, &self.name, name_focused))
                    .when_some(self.picker.clone(), |d, picker| {
                        d.child(form_field("Machine", false, picker))
                    })
                    .error(self.error.clone().map(|e| error_band(e, None)))
                    .actions(
                        Button::new("name-dialog-cancel", "Cancel", ButtonKind::Secondary)
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(CreateDialogEvent::Cancel)),
                            ),
                        Button::new("name-dialog-save", "Create", ButtonKind::Primary)
                            .kbd("\u{21b5}")
                            .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                    )
                    .on_dismiss(move |_, cx| {
                        weak.update(cx, |_, cx| cx.emit(CreateDialogEvent::Cancel))
                            .ok();
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::machine_choices;

    #[test]
    fn the_picker_exists_only_with_more_than_this_computer() {
        assert!(
            machine_choices(&[]).is_empty(),
            "this computer alone needs no picker"
        );
        let linked = [
            json!({ "name": "box", "link": "connected" }),
            json!({ "name": "vps", "link": "offline", "error": "ssh timed out" }),
            json!({ "name": "tmp", "link": "connected", "temporary": true }),
        ];
        let items = machine_choices(&linked);
        let shown: Vec<(&str, bool)> = items
            .iter()
            .map(|i| (i.value.as_ref(), i.disabled))
            .collect();
        assert_eq!(
            shown,
            [("local", false), ("box", false), ("vps", true)],
            "this computer first, a machine that is not connected is listed faded, a temporary one is not listed"
        );
        assert_eq!(items[2].note.as_deref(), Some("offline: ssh timed out"));
    }
}
