//! The window's overlays (dialogs, popups, toasts, windows from `openOverlay`) draw in one
//! deferred layer. A side panel's resize edge is deferred too (`side_width`, priority 0), so the
//! edge paints over the panel's rows; overlays left in the tree would paint and hit-test under it,
//! and the edge would light up and take the pointer through a dialog (t-5240dsz3).
//!
//! Deferred draws paint in priority order across the window, nested ones included: menus are 2,
//! Rust dialogs `dialog::DIALOG_PRIORITY` and popovers `select::POPOVER_PRIORITY`. Overlays sit at
//! 1, under all of them, so a menu a view opens inside an overlay still draws above it.

use gpui::*;

pub const OVERLAY_PRIORITY: usize = 1;

/// The window's overlays, then the drag layers that must stay in front of them, over the whole window.
pub fn overlays(children: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    deferred(div().absolute().inset_0().children(children)).with_priority(OVERLAY_PRIORITY).into_any_element()
}
