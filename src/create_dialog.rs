//! The name of a new workflow, inbox or folder, asked on one dialog. A create flow
//! on an app that knows more than one machine adds the machine picker below the name (default: this
//! computer, a machine that is not connected is listed faded). With only this computer there is no
//! machine picker. A workflow also asks which plugin to make it in, under the machine picker. Enter
//! saves, Esc cancels, and the window turns the answer into the daemon's write.

use std::collections::BTreeMap;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState};
use serde_json::Value;

use crate::daemon::LOCAL_MACHINE;
use crate::new_session::machine_items;
use crate::plugin_picker::{PluginPickEvent, PluginPicker};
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
    /// The Plugin picker's data. None: the dialog makes nothing that lives in a plugin, so it has no picker.
    pub plugins: Option<PluginChoices>,
}

/// The own plugins of every machine, and the plugin last chosen for each machine.
pub struct PluginChoices {
    pub plugins: Vec<(String, String)>,
    pub remembered: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CreateDialogEvent {
    Cancel,
    /// `machine` is Some only when the dialog showed the picker. `plugin` is the plugin the Plugin picker chose, and None for a
    /// dialog without that picker.
    Submit {
        name: String,
        machine: Option<String>,
        plugin: Option<String>,
    },
    /// The "New plugin..." row asks for `plugin.new` on `machine`. The window answers with `plugin_made` or `plugin_failed`.
    NewPlugin {
        machine: String,
        name: String,
        title: String,
    },
}

pub struct CreateDialog {
    noun: &'static str,
    title: SharedString,
    icon: Icon,
    name: Entity<InputState>,
    picker: Option<Entity<Select>>,
    plugin_picker: Option<Entity<PluginPicker>>,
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
        // The scoped machine when the picker offers it, else this computer.
        let machine = crate::machine_scope::default_machine();
        let machine = if spec.machines.iter().any(|m| m.value.as_ref() == machine) { machine } else { LOCAL_MACHINE.to_owned() };
        let picker = (!spec.machines.is_empty()).then(|| {
            cx.new(|cx| {
                let mut select = Select::new("name-dialog-machine", window, cx);
                select.set_leading_icon(Some(Icon::Terminal));
                select.set_items(spec.machines.clone(), cx);
                select.set_selected(spec.machines.iter().find(|m| m.value.as_ref() == machine).or_else(|| spec.machines.iter().find(|m| m.value == LOCAL_MACHINE)).cloned(), cx);
                select
            })
        });
        let plugin_picker = spec.plugins.map(|choices| {
            cx.new(|cx| {
                let mut picker = PluginPicker::new("name-dialog-plugin", &machine, window, cx);
                picker.set_plugins(choices.plugins, choices.remembered, cx);
                picker
            })
        });
        let mut subscriptions = vec![cx.subscribe_in(&name, window, |this, _, event: &InputEvent, _, cx| match event {
            InputEvent::PressEnter { .. } => this.submit(cx),
            InputEvent::Change => {
                this.error = None;
                cx.notify();
            }
            _ => {}
        })];
        if let Some(picker) = &picker {
            subscriptions.push(cx.subscribe(picker, |this, _, SelectEvent::Change(item), cx| {
                this.machine = item.value.to_string();
                if let Some(plugins) = &this.plugin_picker {
                    plugins.update(cx, |p, cx| p.set_machine(&item.value, cx));
                }
                cx.notify();
            }));
        }
        if let Some(plugins) = &plugin_picker {
            subscriptions.push(cx.subscribe(plugins, |this, _, PluginPickEvent::New { machine, name, title }, cx| {
                this.error = None;
                cx.emit(CreateDialogEvent::NewPlugin { machine: machine.clone(), name: name.clone(), title: title.clone() });
            }));
        }
        let weak = cx.entity().downgrade();
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            if weak.update(cx, |this, cx| this.on_keystroke(&event.keystroke, window, cx)).unwrap_or(false) {
                cx.stop_propagation();
            }
        }));
        CreateDialog { noun: spec.label, title: spec.title.into(), icon: spec.icon, name, picker, plugin_picker, machine, error: None, focus: cx.focus_handle(), _subscriptions: subscriptions }
    }

    #[cfg(test)]
    pub fn has_picker(&self) -> bool {
        self.picker.is_some()
    }

    #[cfg(test)]
    pub fn error_for_test(&self) -> Option<String> {
        self.error.clone()
    }

    #[cfg(test)]
    pub fn plugin_picker(&self) -> Option<Entity<PluginPicker>> {
        self.plugin_picker.clone()
    }

    /// `plugin.new` made `name` on `machine`: the picker lists it and chooses it.
    pub fn plugin_made(&mut self, machine: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(plugins) = self.plugin_picker.clone() {
            plugins.update(cx, |p, cx| p.made(machine, name, window, cx));
        }
    }

    /// `plugin.new` was refused: the band says why and the typed name stays.
    pub fn plugin_failed(&mut self, message: String, cx: &mut Context<Self>) {
        if let Some(plugins) = self.plugin_picker.clone() {
            plugins.update(cx, |p, cx| p.failed(cx));
        }
        self.error = Some(message);
        cx.notify();
    }

    #[cfg(test)]
    pub fn type_name(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx));
    }

    #[cfg(test)]
    pub fn choose_machine(&mut self, machine: &str, cx: &mut Context<Self>) {
        self.machine = machine.to_owned();
        if let Some(plugins) = &self.plugin_picker {
            plugins.update(cx, |p, cx| p.set_machine(machine, cx));
        }
    }

    #[cfg(test)]
    pub fn submit_now(&mut self, cx: &mut Context<Self>) {
        self.submit(cx);
    }

    /// A dialog with a Plugin picker makes nothing until a plugin is chosen.
    fn plugin_chosen(&self, cx: &App) -> bool {
        self.plugin_picker.as_ref().is_none_or(|p| p.read(cx).chosen().is_some())
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.error = Some(format!("A {} needs a name", self.noun));
            return cx.notify();
        }
        let plugin = self.plugin_picker.as_ref().and_then(|p| p.read(cx).chosen().map(str::to_owned));
        if self.plugin_picker.is_some() && plugin.is_none() {
            return;
        }
        cx.emit(CreateDialogEvent::Submit { name, machine: self.picker.is_some().then(|| self.machine.clone()), plugin });
    }

    /// Esc closes unless a picker's list is open (it closes first) or the plugin name is being typed (Esc leaves it), and Tab moves
    /// between the name and the pickers.
    fn on_keystroke(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(picker) = self.picker.clone()
            && picker.update(cx, |s, cx| s.handle_key(keystroke, window, cx))
        {
            return true;
        }
        if let Some(plugins) = self.plugin_picker.clone()
            && plugins.update(cx, |p, cx| p.handle_key(keystroke, window, cx))
        {
            return true;
        }
        let m = keystroke.modifiers;
        if keystroke.key == "tab" && !m.platform && !m.control && !m.alt && (self.picker.is_some() || self.plugin_picker.is_some()) {
            self.move_focus(m.shift, window, cx);
            return true;
        }
        if keystroke.key == "escape" && !keystroke.modifiers.modified() {
            cx.emit(CreateDialogEvent::Cancel);
            return true;
        }
        false
    }

    fn move_focus(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = &self.picker {
            picker.update(cx, |s, cx| s.close(window, cx));
        }
        if let Some(plugins) = &self.plugin_picker {
            plugins.update(cx, |p, cx| p.close_list(window, cx));
        }
        let mut handles = vec![self.name.read(cx).focus_handle(cx)];
        handles.extend(self.picker.as_ref().map(|p| p.read(cx).focus_handle().clone()));
        handles.extend(self.plugin_picker.as_ref().map(|p| p.read(cx).focus_handle(cx)));
        let at = handles.iter().position(|h| h.contains_focused(window, cx));
        let next = match at {
            Some(at) if backwards => (at + handles.len() - 1) % handles.len(),
            Some(at) => (at + 1) % handles.len(),
            None => 0,
        };
        window.focus(&handles[next], cx);
    }
}

impl Render for CreateDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.name.update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
        if !self.focus.contains_focused(window, cx) {
            // Selected after the focus, which puts the caret back at the end.
            self.name.update(cx, |s, cx| {
                s.focus(window, cx);
                s.select_all(window, cx);
            });
        }
        let name_focused = self.name.read(cx).focus_handle(cx).is_focused(window);
        let weak = cx.entity().downgrade();
        div().id("name-dialog").absolute().inset_0().track_focus(&self.focus).child(
            Dialog::new("name-dialog-panel", self.title.clone(), self.icon)
                .child(text_field("Name", false, &self.name, name_focused))
                .when_some(self.picker.clone(), |d, picker| d.child(form_field("Machine", false, picker)))
                .when_some(self.plugin_picker.clone(), |d, plugins| d.child(form_field("Plugin", false, plugins)))
                .error(self.error.clone().map(|e| error_band(e, None)))
                .actions(
                    Button::new("name-dialog-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(CreateDialogEvent::Cancel))),
                    Button::new("name-dialog-save", "Create", ButtonKind::Primary).kbd("\u{21b5}").disabled(!self.plugin_chosen(cx)).on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                )
                .on_dismiss(move |_, cx| {
                    weak.update(cx, |_, cx| cx.emit(CreateDialogEvent::Cancel)).ok();
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    use gpui::prelude::*;
    use gpui::{Context, Entity, IntoElement, Render, TestAppContext, Window, div};
    use serde_json::json;

    use super::{CreateDialog, CreateDialogEvent, CreateSpec, PluginChoices, machine_choices};
    use crate::new_session::machine_items;
    use crate::ui::Icon;

    struct Host(Entity<CreateDialog>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    fn workflow_dialog(cx: &mut TestAppContext) -> (Entity<CreateDialog>, Rc<RefCell<Vec<CreateDialogEvent>>>, &mut gpui::VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let spec = CreateSpec {
            title: "New workflow".into(),
            icon: Icon::GitBranch,
            label: "workflow",
            value: "New workflow".into(),
            placeholder: "Workflow name".into(),
            machines: machine_items(&[json!({ "name": "box", "link": "connected" })]),
            plugins: Some(PluginChoices {
                plugins: vec![("local".into(), "home".into()), ("local".into(), "lab".into()), ("box".into(), "ops".into())],
                remembered: BTreeMap::from([("local".to_owned(), "lab".to_owned()), ("box".to_owned(), "gone".to_owned())]),
            }),
        };
        let (host, cx) = cx.add_window_view(|window, cx| Host(cx.new(|cx| CreateDialog::new(spec, window, cx))));
        let dialog = cx.read(|cx| host.read(cx).0.clone());
        let events = Rc::new(RefCell::new(Vec::new()));
        let seen = events.clone();
        cx.update(|_, cx| cx.subscribe(&dialog, move |_, event: &CreateDialogEvent, _| seen.borrow_mut().push(event.clone())).detach());
        (dialog, events, cx)
    }

    #[gpui::test]
    fn the_plugin_picker_starts_on_the_last_plugin_of_the_machine_and_follows_the_machine_picker(cx: &mut TestAppContext) {
        let (dialog, events, cx) = workflow_dialog(cx);
        let picker = cx.read(|cx| dialog.read(cx).plugin_picker().unwrap());
        let shown = |cx: &gpui::VisualTestContext| cx.read(|cx| (picker.read(cx).listed(cx), picker.read(cx).chosen().map(str::to_owned)));
        assert_eq!(shown(cx), (vec!["home".to_owned(), "lab".into(), "+new".into()], Some("lab".to_owned())));

        dialog.update(cx, |d, cx| d.choose_machine("box", cx));
        assert_eq!(shown(cx), (vec!["ops".to_owned(), "+new".into()], Some("ops".to_owned())), "the box's own list; its remembered plugin is gone, so its only one is chosen");

        dialog.update(cx, |d, cx| d.choose_machine("local", cx));
        dialog.update_in(cx, |d, window, cx| {
            d.type_name("Triage", window, cx);
            d.submit_now(cx);
        });
        assert_eq!(*events.borrow(), [CreateDialogEvent::Submit { name: "Triage".into(), machine: Some("local".into()), plugin: Some("lab".into()) }]);
    }

    /// t-ot2x2ch6: with the window scoped to a machine, a new workflow, inbox or folder starts there.
    #[gpui::test]
    fn the_machine_picker_starts_on_the_scoped_machine(cx: &mut TestAppContext) {
        crate::machine_scope::set(Some("box"));
        let (dialog, events, cx) = workflow_dialog(cx);
        crate::machine_scope::set(None);
        dialog.update_in(cx, |d, window, cx| {
            d.type_name("Triage", window, cx);
            d.submit_now(cx);
        });
        assert_eq!(*events.borrow(), [CreateDialogEvent::Submit { name: "Triage".into(), machine: Some("box".into()), plugin: Some("ops".into()) }]);
    }

    #[gpui::test]
    fn a_name_typed_on_the_new_plugin_row_asks_the_window_and_the_answer_chooses_the_plugin(cx: &mut TestAppContext) {
        let (dialog, events, cx) = workflow_dialog(cx);
        let picker = cx.read(|cx| dialog.read(cx).plugin_picker().unwrap());
        picker.update_in(cx, |p, window, cx| {
            p.pick_for_test("+new", window, cx);
            p.type_name_for_test("My  Notes_2 ", window, cx);
        });
        assert_eq!(*events.borrow(), [CreateDialogEvent::NewPlugin { machine: "local".into(), name: "my-notes-2".into(), title: "My  Notes_2".into() }]);

        dialog.update_in(cx, |d, window, cx| d.plugin_made("local", "my-notes-2", window, cx));
        assert_eq!(cx.read(|cx| picker.read(cx).chosen().map(str::to_owned)), Some("my-notes-2".to_owned()));
        assert_eq!(cx.read(|cx| picker.read(cx).listed(cx)), ["home", "lab", "my-notes-2", "+new"]);
    }

    #[gpui::test]
    fn a_refused_new_plugin_keeps_its_name_and_says_why(cx: &mut TestAppContext) {
        let (dialog, _, cx) = workflow_dialog(cx);
        let picker = cx.read(|cx| dialog.read(cx).plugin_picker().unwrap());
        picker.update_in(cx, |p, window, cx| p.pick_for_test("+new", window, cx));
        dialog.update(cx, |d, cx| d.plugin_failed("plugin id taken".into(), cx));
        assert!(cx.read(|cx| picker.read(cx).is_naming()), "the name field stays to be fixed");
        assert_eq!(cx.read(|cx| dialog.read(cx).error_for_test()), Some("plugin id taken".to_owned()));
    }

    #[test]
    fn the_picker_exists_only_with_more_than_this_computer() {
        assert!(machine_choices(&[]).is_empty(), "this computer alone needs no picker");
        let linked =
            [json!({ "name": "box", "link": "connected" }), json!({ "name": "vps", "link": "offline", "error": "ssh timed out" }), json!({ "name": "tmp", "link": "connected", "temporary": true })];
        let items = machine_choices(&linked);
        let shown: Vec<(&str, bool)> = items.iter().map(|i| (i.value.as_ref(), i.disabled)).collect();
        assert_eq!(shown, [("local", false), ("box", false), ("vps", true)], "this computer first, a machine that is not connected is listed faded, a temporary one is not listed");
        assert_eq!(items[2].note.as_deref(), Some("offline: ssh timed out"));
    }
}
