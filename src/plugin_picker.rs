//! The Plugin picker of the New workspace form and the New workflow dialog: the chosen machine's own plugins and "New
//! plugin...". The last row swaps the picker for a name field in the same slot, so nothing around it moves. Every piece lives in a
//! plugin, so the form's Create waits until one is chosen.
//! The owner runs `plugin.new` when the picker asks, reports the answer back, and keeps each machine's last choice in
//! `Model::last_plugin` (view.json).

use std::collections::BTreeMap;

use gpui::*;
use gpui_base::input::{InputEvent, InputState};
use serde_json::Value;

use crate::ui::form::text_control;
use crate::ui::{Icon, Select, SelectEvent, SelectItem};

/// Plugin names are `[a-z0-9-]`, so this value never names one.
const NEW_VALUE: &str = "+new";
const PLACEHOLDER: &str = "Choose a plugin";
const NEW_LABEL: &str = "New plugin\u{2026}";

pub enum PluginPickEvent {
    /// A name was typed on the "New plugin..." row: the owner runs `plugin.new` for `machine` and answers `made` or `failed`.
    New { machine: String, name: String },
}

impl EventEmitter<PluginPickEvent> for PluginPicker {}

/// The own plugins of each machine that are switched on there, from a `plugin.list` answer.
pub fn own_plugins(list: &Value) -> Vec<(String, String)> {
    let rows = list["plugins"].as_array().map(Vec::as_slice).unwrap_or_default();
    rows.iter().filter(|row| row["origin"] == "mine" && row["enabled"] == true).filter_map(|row| Some((row["machine"].as_str()?.to_owned(), row["name"].as_str()?.to_owned()))).collect()
}

/// The picker's rows for one machine's plugins.
fn items(plugins: &[&str]) -> Vec<SelectItem> {
    let mut items: Vec<SelectItem> = plugins.iter().map(|name| SelectItem::new(*name, *name).icon(Icon::Layers)).collect();
    items.push(SelectItem::new(NEW_VALUE, NEW_LABEL).icon(Icon::Plus));
    items
}

pub struct PluginPicker {
    select: Entity<Select>,
    name: Entity<InputState>,
    plugins: Vec<(String, String)>,
    remembered: BTreeMap<String, String>,
    machine: String,
    chosen: Option<String>,
    naming: bool,
    busy: bool,
    _subscriptions: Vec<Subscription>,
}

impl PluginPicker {
    pub fn new(id: &'static str, machine: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let select = cx.new(|cx| {
            let mut select = Select::new(id, window, cx);
            select.set_leading_icon(Some(Icon::Layers));
            select.set_placeholder(PLACEHOLDER, cx);
            select
        });
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name the plugin: letters, digits and -"));
        let subscriptions = vec![
            cx.subscribe_in(&select, window, |this, _, SelectEvent::Change(item), window, cx| this.picked(item.value.as_ref(), window, cx)),
            cx.subscribe_in(&name, window, |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.ask_new(cx);
                }
            }),
        ];
        let mut picker =
            PluginPicker { select, name, plugins: Vec::new(), remembered: BTreeMap::new(), machine: machine.to_owned(), chosen: None, naming: false, busy: false, _subscriptions: subscriptions };
        picker.sync(cx);
        picker
    }

    /// The plugins every machine has, and the plugin last chosen for each machine. The chosen machine's remembered plugin is
    /// picked again when it is still there, else its only plugin, else none.
    pub fn set_plugins(&mut self, plugins: Vec<(String, String)>, remembered: BTreeMap<String, String>, cx: &mut Context<Self>) {
        self.plugins = plugins;
        self.remembered = remembered;
        self.apply_remembered(cx);
    }

    /// The form's machine changed: the list is that machine's, and so is the remembered choice.
    pub fn set_machine(&mut self, machine: &str, cx: &mut Context<Self>) {
        if machine == self.machine {
            return;
        }
        self.machine = machine.to_owned();
        self.naming = false;
        self.apply_remembered(cx);
    }

    pub fn chosen(&self) -> Option<&str> {
        self.chosen.as_deref()
    }

    fn here(&self) -> Vec<&str> {
        self.plugins.iter().filter(|(machine, _)| *machine == self.machine).map(|(_, name)| name.as_str()).collect()
    }

    fn apply_remembered(&mut self, cx: &mut Context<Self>) {
        let here = self.here();
        let only = (here.len() == 1).then(|| here[0].to_owned());
        self.chosen = self.remembered.get(&self.machine).filter(|name| here.contains(&name.as_str())).cloned().or(only);
        self.sync(cx);
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let items = items(&self.here());
        let value = self.chosen.clone().unwrap_or_default();
        let selected = items.iter().find(|i| i.value.as_ref() == value).cloned();
        self.select.update(cx, |select, cx| {
            select.set_items(items, cx);
            select.set_selected(selected, cx);
        });
        cx.notify();
    }

    fn picked(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        if value == NEW_VALUE {
            self.naming = true;
            self.name.update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.name.read(cx).focus_handle(cx).focus(window, cx);
            // The row is a command, not a choice: the list keeps showing the plugin that stays chosen.
            self.sync(cx);
        } else {
            self.chosen = (!value.is_empty()).then(|| value.to_owned());
        }
        cx.notify();
    }

    fn ask_new(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() || self.busy {
            return;
        }
        self.busy = true;
        cx.emit(PluginPickEvent::New { machine: self.machine.clone(), name });
        cx.notify();
    }

    /// `plugin.new` made `name` on `machine`: it is listed and chosen.
    pub fn made(&mut self, machine: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = false;
        if !self.plugins.iter().any(|(m, n)| m == machine && n == name) {
            self.plugins.push((machine.to_owned(), name.to_owned()));
        }
        if machine == self.machine {
            self.naming = false;
            self.chosen = Some(name.to_owned());
            self.sync(cx);
            let handle = self.select.read(cx).focus_handle().clone();
            window.focus(&handle, cx);
        }
    }

    /// `plugin.new` was refused: the name stays to be fixed.
    pub fn failed(&mut self, cx: &mut Context<Self>) {
        self.busy = false;
        cx.notify();
    }

    #[cfg(test)]
    pub fn is_naming(&self) -> bool {
        self.naming
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.naming { self.name.read(cx).focus_handle(cx) } else { self.select.read(cx).focus_handle().clone() }
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        if self.naming { self.name.read(cx).focus_handle(cx).is_focused(window) } else { self.select.read(cx).has_focus(window, cx) }
    }

    pub fn close_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select.update(cx, |s, cx| s.close(window, cx));
    }

    /// Whether the key was the picker's: Esc leaves the name field for the list, and the list takes its own keys.
    pub fn handle_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.naming {
            if keystroke.key == "escape" && !keystroke.modifiers.modified() && self.has_focus(window, cx) {
                self.naming = false;
                self.busy = false;
                let handle = self.select.read(cx).focus_handle().clone();
                window.focus(&handle, cx);
                cx.notify();
                return true;
            }
            return false;
        }
        self.select.update(cx, |s, cx| s.handle_key(keystroke, window, cx))
    }

    #[cfg(test)]
    pub fn listed(&self, cx: &App) -> Vec<String> {
        self.select.read(cx).items_for_test().iter().map(|i| i.value.to_string()).collect()
    }

    #[cfg(test)]
    pub fn pick_for_test(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.picked(value, window, cx);
    }

    #[cfg(test)]
    pub fn type_name_for_test(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx));
        self.ask_new(cx);
    }
}

impl Render for PluginPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.naming {
            self.name.update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
            let focused = self.name.read(cx).focus_handle(cx).is_focused(window);
            return text_control(&self.name, focused).into_any_element();
        }
        self.select.clone().into_any_element()
    }
}
