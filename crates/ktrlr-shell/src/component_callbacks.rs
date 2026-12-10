//! Handles the built-in input components use to call script callbacks from native events.

use std::{
    cell::Cell,
    rc::{Rc, Weak},
};

use gpui::{AnyElement, App, Window};

/// A deliberately closed value a script callback may return.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ComponentCallbackValue {
    Null,
    String(String),
    Number(f64),
    Boolean(bool),
}

/// Immutable plain data passed to and from script callbacks.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ComponentDataValue {
    Null,
    Boolean(bool),
    Number(f64),
    String(String),
    Array(Vec<ComponentDataValue>),
    Object(Vec<(String, ComponentDataValue)>),
}

#[derive(Clone)]
pub(crate) struct ComponentCallback {
    runtime: Weak<crate::ShellRuntime>,
    id: u64,
}

impl ComponentCallback {
    pub(crate) fn from_runtime(runtime: &Rc<crate::ShellRuntime>, id: u64) -> Self {
        Self { runtime: Rc::downgrade(runtime), id }
    }

    pub(crate) fn invoke_data_with(&self, arguments: &[ComponentDataValue], window: &mut Window, cx: &mut App) -> anyhow::Result<()> {
        let runtime = self.runtime.upgrade().ok_or_else(|| anyhow::anyhow!("component callback runtime has been released"))?;
        runtime.dispatch_component_event_data(self.id, arguments, window, cx).map(|_| ())
    }
}

#[derive(Clone)]
pub(crate) struct ComponentElementCallback {
    callback: ComponentCallback,
    active: Rc<Cell<bool>>,
}

impl ComponentElementCallback {
    pub(crate) fn from_runtime(runtime: &Rc<crate::ShellRuntime>, id: u64) -> Self {
        Self { callback: ComponentCallback::from_runtime(runtime, id), active: Rc::new(Cell::new(false)) }
    }

    /// Builds a frame-owned inline subtree whose child callbacks retire with that frame.
    pub(crate) fn build_interactive_data_with(&self, arguments: &[ComponentDataValue], window: &mut Window, cx: &mut App) -> anyhow::Result<Option<AnyElement>> {
        anyhow::ensure!(!self.active.replace(true), "component element callback is already running");
        struct Reset<'a>(&'a Cell<bool>);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.0.set(false)
            }
        }
        let _reset = Reset(&self.active);
        let runtime = self.callback.runtime.upgrade().ok_or_else(|| anyhow::anyhow!("component callback runtime has been released"))?;
        runtime.dispatch_inline_element_data(self.callback.id, arguments, window, cx)
    }
}
