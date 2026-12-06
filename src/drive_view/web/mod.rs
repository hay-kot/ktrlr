//! An HTML document of Drive in a web view. The Drive view holds a `WebSurface` and paints its
//! element; where ktrlr cannot embed a web view it holds none and shows the document's source.
//!
//! One module per concern keeps the platform out of the Drive view: `serve` answers the
//! `ktrlr-drive:` scheme and `policy` decides navigations (both pure, tested everywhere), and
//! `macos` is the one platform surface.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{AnyElement, App, Hsla, Window};

use super::data::Backend;

// Only the macOS surface calls `policy` and `serve` and reads what a page asks for; the rest of
// the platforms still compile and test them, which keeps the rules in one place.
#[cfg(target_os = "macos")]
mod macos;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod policy;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod serve;

/// One HTML document in a web view, as the Drive view uses it. A surface belongs to one project
/// and path: another document gets a new surface, so nothing a page stored reaches the next one.
pub trait WebSurface {
    /// Follows ktrlr's theme and zoom. Cheap to call on every frame: it touches the platform only
    /// when `look` changed.
    fn sync_look(&self, look: &Look, cx: &mut App);

    /// What the pane paints for the page.
    fn element(&self) -> AnyElement;

    /// Writes a PNG of the page to `out`, then calls `done`. A web view is a hole in GPUI's frame,
    /// so this is how anything sees what a page shows.
    fn snapshot(&self, out: PathBuf, cx: &mut App, done: Box<dyn FnOnce(Result<(), String>)>);
}

/// What the page's frame takes from ktrlr: the person's theme and zoom.
#[derive(Clone, Copy, PartialEq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct Look {
    pub dark: bool,
    pub background: Hsla,
    pub zoom: f32,
}

/// What the page asks of the Drive view.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct WebEvents {
    /// Open another document of the page's project, by its path.
    pub open_document: Box<dyn Fn(String)>,
}

/// Makes the surface for `path` of `project`, or None where ktrlr cannot embed a web view.
pub type WebFactory = fn(backend: &Arc<dyn Backend>, project: &str, path: &str, events: WebEvents, window: &mut Window, cx: &mut App) -> Option<Box<dyn WebSurface>>;

pub fn create(backend: &Arc<dyn Backend>, project: &str, path: &str, events: WebEvents, window: &mut Window, cx: &mut App) -> Option<Box<dyn WebSurface>> {
    // Only macOS composites native views into a GPUI window (`NativeView::new` fails elsewhere).
    #[cfg(target_os = "macos")]
    return macos::create(backend.clone(), project, path, events, window, cx);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (backend, project, path, events, window, cx);
        None
    }
}
