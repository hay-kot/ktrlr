//! An HTML document of Drive in a web view. The Drive view holds a `WebSurface` and paints its
//! element; where ktrlr cannot embed a web view it holds none and shows the document's source.
//!
//! One module per concern keeps the platform out of the Drive view: `serve` answers the
//! `ktrlr-drive:` scheme and `policy` decides navigations (both pure, tested everywhere), and
//! `macos` is the one platform surface.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{AnyElement, App, FocusHandle, Hsla, Window};

use super::data::Backend;

pub mod bridge;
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

    /// Loads the document again. WebKit keeps the scroll position.
    fn reload(&self);

    /// Takes GPUI focus while the page has the keyboard. The pane learns of a click in the page
    /// from it, and keeps it only while it paints `element`.
    fn focus_handle(&self) -> FocusHandle;

    /// What the pane paints for the page. While `covered`, an occluding layer sits over it: a web
    /// view takes every mouse move under it, so a GPUI drag across the pane needs the cover.
    fn element(&self, covered: bool) -> AnyElement;

    /// Writes a PNG of the page to `out`, then calls `done`. A web view is a hole in GPUI's frame,
    /// so this is how anything sees what a page shows.
    fn snapshot(&self, out: PathBuf, cx: &mut App, done: Box<dyn FnOnce(Result<(), String>)>);
    /// Runs a call of the comment script (`bridge::show_call`, `bridge::scroll_call`) in its content world. The page's
    /// own scripts never see it.
    fn comments_call(&self, call: String);
}

/// What the page's frame takes from ktrlr: the person's theme and zoom.
#[derive(Clone, Copy, PartialEq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct Look {
    pub dark: bool,
    pub background: Hsla,
    pub zoom: f32,
    /// The window is translucent (`window_blur`), so `background` would paint over its backdrop.
    pub blurred: bool,
}

/// What the page asks of the Drive view.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct WebEvents {
    /// Open another document of the page's project, by its path.
    pub open_document: Box<dyn Fn(String)>,
    /// What the comment script in the page reports: the selection, where the marks are, a click on one.
    pub page: Box<dyn Fn(bridge::PageMessage)>,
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

#[cfg(test)]
pub(crate) mod testing {
    //! A recording surface and factory for tests, which cannot make a `WKWebView`.

    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::Arc;

    use gpui::{AnyElement, App, FocusHandle, InteractiveElement as _, IntoElement as _, ParentElement as _, Styled as _, Window, div};

    use super::{Look, WebEvents, WebSurface};
    use crate::drive_view::data::Backend;

    /// What a test sees of one surface the factory made.
    pub struct Made {
        pub project: String,
        pub path: String,
        pub open_document: Rc<dyn Fn(String)>,
        /// Plays a message of the page's comment script into the view.
        pub page: Rc<dyn Fn(super::bridge::PageMessage)>,
        /// The comment script calls the view made, in order.
        pub calls: Rc<RefCell<Vec<String>>>,
        pub focus: FocusHandle,
        pub reloads: Rc<Cell<usize>>,
        pub covered: Rc<Cell<Option<bool>>>,
    }

    thread_local! {
        static MADE: RefCell<Vec<Made>> = const { RefCell::new(Vec::new()) };
    }

    pub fn forget() {
        MADE.with(|made| made.borrow_mut().clear());
    }

    pub fn made<T>(read: impl FnOnce(&[Made]) -> T) -> T {
        MADE.with(|made| read(&made.borrow()))
    }

    pub struct Page {
        pub focus: FocusHandle,
        pub reloads: Rc<Cell<usize>>,
        pub covered: Rc<Cell<Option<bool>>>,
        pub calls: Rc<RefCell<Vec<String>>>,
    }

    impl Page {
        pub fn new(cx: &mut App) -> Self {
            Page { focus: cx.focus_handle(), reloads: Rc::default(), covered: Rc::default(), calls: Rc::default() }
        }
    }

    impl WebSurface for Page {
        fn reload(&self) {
            self.reloads.set(self.reloads.get() + 1);
        }

        fn sync_look(&self, _: &Look, _: &mut App) {}

        fn focus_handle(&self) -> FocusHandle {
            self.focus.clone()
        }

        fn element(&self, covered: bool) -> AnyElement {
            self.covered.set(Some(covered));
            div().size_full().track_focus(&self.focus).into_any_element()
        }

        fn snapshot(&self, _: std::path::PathBuf, _: &mut App, done: Box<dyn FnOnce(Result<(), String>)>) {
            done(Ok(()));
        }

        fn comments_call(&self, call: String) {
            self.calls.borrow_mut().push(call);
        }
    }

    pub fn factory(_: &Arc<dyn Backend>, project: &str, path: &str, events: WebEvents, _: &mut Window, cx: &mut App) -> Option<Box<dyn WebSurface>> {
        let page = Page::new(cx);
        MADE.with(|made| {
            made.borrow_mut().push(Made {
                project: project.into(),
                path: path.into(),
                open_document: Rc::from(events.open_document),
                page: Rc::from(events.page),
                calls: page.calls.clone(),
                focus: page.focus.clone(),
                reloads: page.reloads.clone(),
                covered: page.covered.clone(),
            })
        });
        Some(Box::new(page))
    }
}
