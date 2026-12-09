//! The macOS surface: a `WKWebView` that `gpui::NativeView` composites into the Drive pane. All of
//! it runs on the main thread. The page never reads the disk: its document and the files beside
//! it come through the `ktrlr-drive:` scheme, answered from `drive.file` (see `serve`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

use block2::RcBlock;
use gpui::prelude::FluentBuilder as _;
use gpui::{AnyElement, App, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement as _, NativeView, ParentElement as _, Styled as _, Window, div};
use ktrlr_shell::action::ShellAction;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread as _, DefinedClass, MainThreadMarker, MainThreadOnly, Message as _, define_class, msg_send};
use objc2_app_kit::{NSAppearance, NSAppearanceCustomization as _, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSColor, NSImage};
use objc2_foundation::{NSDictionary, NSError, NSHTTPURLResponse, NSPoint, NSRect, NSSize, NSString, NSURL, NSURLRequest};
use objc2_web_kit::{
    WKContentWorld, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationType, WKScriptMessage, WKScriptMessageHandler, WKSnapshotConfiguration, WKUIDelegate,
    WKURLSchemeHandler, WKURLSchemeTask, WKUserContentController, WKUserScript, WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore, WKWindowFeatures,
};

use super::policy::{self, Decision, Nav};
use super::serve::{self, Tasks};
use super::{Look, WebEvents, WebSurface, bridge};
use crate::drive_view::data::Backend;
use crate::links::{self, Target};

/// The page's own scrollbar has no width, so WKWebView's wide white track would show the frame's
/// background instead of the page's. Scrollers inside the page get a thin mid grey bar that reads
/// on light and dark pages. Hive's frame uses the same style. It goes in first, so a page can still
/// restyle its scrollbars.
const SCROLLBAR_STYLE: &str = "html{scrollbar-width:none}html::-webkit-scrollbar{width:0;height:0}::-webkit-scrollbar{width:9px;height:9px}::-webkit-scrollbar-thumb{background:rgb(128 128 128/45%);border:2px solid transparent;border-radius:6px;background-clip:content-box}::-webkit-scrollbar-track,::-webkit-scrollbar-corner{background:transparent}";

pub fn create(backend: Arc<dyn Backend>, project: &str, path: &str, events: WebEvents, window: &mut Window, cx: &mut App) -> Option<Box<dyn WebSurface>> {
    // Tests run off the main thread, where AppKit objects cannot be made.
    let mtm = MainThreadMarker::new()?;
    let (requests, incoming) = async_channel::unbounded();
    let state = Rc::new(RefCell::new(SchemeState::default()));
    let handler = SchemeHandler::new(mtm, SchemeIvars { state: state.clone(), requests });
    let delegate = Delegate::new(mtm, DelegateIvars { shown: path.to_owned(), events });

    let web_view = unsafe {
        let configuration = WKWebViewConfiguration::new(mtm);
        // A store of its own per view: nothing a page keeps outlives it or reaches another document.
        configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
        configuration.preferences().setJavaScriptCanOpenWindowsAutomatically(false);
        configuration.setURLSchemeHandler_forURLScheme(Some(ProtocolObject::from_ref(&*handler)), &NSString::from_str(serve::SCHEME));
        let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(WKUserScript::alloc(mtm), &NSString::from_str(&scrollbar_script()), WKUserScriptInjectionTime::AtDocumentStart, true);
        let controller = configuration.userContentController();
        controller.addUserScript(&script);
        // The comment script and its handler live in a world of their own: the page's scripts run in the page world
        // and can neither call the script nor post to the handler.
        let world = WKContentWorld::worldWithName(&NSString::from_str(bridge::WORLD), mtm);
        let comments = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
            WKUserScript::alloc(mtm),
            &NSString::from_str(bridge::SCRIPT),
            WKUserScriptInjectionTime::AtDocumentEnd,
            true,
            &world,
        );
        controller.addUserScript(&comments);
        controller.addScriptMessageHandler_contentWorld_name(ProtocolObject::from_ref(&*delegate), &world, &NSString::from_str(bridge::HANDLER));
        (WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)), &configuration), world)
    };
    let (web_view, world) = web_view;
    // SAFETY: a live NSView that is in no view hierarchy yet.
    let native = unsafe { NativeView::new(NonNull::from(&*web_view).cast::<c_void>(), window, cx) }.ok()?;
    reserve_global_bindings(&native);

    unsafe {
        // `setInspectable` needs macOS 13.3, and only a debug build lets Safari attach.
        if cfg!(debug_assertions) {
            web_view.setInspectable(true);
        }
        web_view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        web_view.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let url = NSURL::URLWithString(&NSString::from_str(&serve::document_url(path)))?;
        web_view.loadRequest(&NSURLRequest::requestWithURL(&url));
    }

    let project = project.to_owned();
    cx.spawn(async move |cx| {
        while let Ok(Request { id, key, task, path }) = incoming.recv().await {
            let (backend, project, state) = (backend.clone(), project.clone(), state.clone());
            let work = cx.background_executor().spawn(async move {
                match path {
                    Ok(path) => serve::respond(&*backend, &project, &path),
                    Err(status) => serve::refusal(status),
                }
            });
            cx.spawn(async move |_| deliver(&state, id, key, &task, work.await)).detach();
        }
    })
    .detach();

    Some(Box::new(Surface { web_view, world, focus: native.focus_handle(cx), native, look: Cell::new(None), _delegate: delegate, _handler: handler }))
}

/// A page cannot swallow a key ktrlr binds for the whole window (the palette, closing a tab).
/// Every other key goes to the page first; copy, select all and find are `terminal` bindings, so
/// the page keeps them.
fn reserve_global_bindings(native: &NativeView) {
    native.reserve_action::<ShellAction>();
    native.reserve_action::<crate::keys::CommandBinding>();
    native.reserve_action::<crate::macos::Quit>();
    native.reserve_action::<crate::macos::Hide>();
    native.reserve_action::<crate::macos::HideOthers>();
    native.reserve_action::<crate::macos::ShowAll>();
    native.reserve_action::<crate::macos::Settings>();
}

fn scrollbar_script() -> String {
    format!("(function(){{var s=document.createElement('style');s.textContent='{SCROLLBAR_STYLE}';(document.head||document.documentElement).prepend(s);}})();")
}

struct Surface {
    web_view: Retained<WKWebView>,
    /// The comment script's content world.
    world: Retained<WKContentWorld>,
    native: NativeView,
    focus: FocusHandle,
    /// The last look pushed to AppKit, so a frame that changed nothing touches nothing.
    look: Cell<Option<Look>>,
    // WebKit keeps its delegate weakly and the handler through the configuration; these keep both alive with the view.
    _delegate: Retained<Delegate>,
    _handler: Retained<SchemeHandler>,
}

impl WebSurface for Surface {
    fn sync_look(&self, look: &Look, cx: &mut App) {
        if self.look.replace(Some(*look)) == Some(*look) {
            return;
        }
        let background: gpui::Rgba = look.background.into();
        unsafe {
            // `prefers-color-scheme` follows ktrlr's theme, not the system's.
            let name = if look.dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua };
            self.web_view.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
            self.web_view.setPageZoom(f64::from(look.zoom));
            let color = NSColor::colorWithSRGBRed_green_blue_alpha(f64::from(background.r), f64::from(background.g), f64::from(background.b), f64::from(background.a));
            self.web_view.setUnderPageBackgroundColor(Some(&color));
        }
        // With `window_blur` the window's backdrop shows through where the page has not caught up, so
        // an opaque theme color would flash over it.
        self.native.set_background(if look.blurred { gpui::Hsla::transparent_black() } else { look.background }, cx);
    }

    fn comments_call(&self, call: String) {
        unsafe { self.web_view.evaluateJavaScript_inFrame_inContentWorld_completionHandler(&NSString::from_str(&call), None, &self.world, None) };
    }

    fn reload(&self) {
        unsafe { self.web_view.reload() };
    }

    fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn element(&self, covered: bool) -> AnyElement {
        div().relative().size_full().child(self.native.clone()).when(covered, |d| d.child(div().absolute().inset_0().occlude())).into_any_element()
    }

    fn snapshot(&self, out: PathBuf, cx: &mut App, done: Box<dyn FnOnce(Result<(), String>)>) {
        let (sender, receiver) = async_channel::bounded::<Result<Vec<u8>, String>>(1);
        cx.spawn(async move |cx| {
            let result = match receiver.recv().await {
                Ok(Ok(tiff)) => cx.background_executor().spawn(async move { write_png(&tiff, &out) }).await,
                Ok(Err(error)) => Err(error),
                Err(_) => Err("the page closed before its snapshot was ready".to_owned()),
            };
            done(result);
        })
        .detach();
        let finished = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
            // SAFETY: WebKit passes either a live image or a live error.
            let tiff = unsafe { image.as_ref() }.and_then(|image| image.TIFFRepresentation()).map(|data| data.to_vec());
            let result = tiff.ok_or_else(|| unsafe { error.as_ref() }.map_or_else(|| "WebKit gave no snapshot".to_owned(), |e| e.localizedDescription().to_string()));
            sender.try_send(result).ok();
        });
        unsafe {
            let configuration = WKSnapshotConfiguration::new(MainThreadMarker::new().expect("a surface lives on the main thread"));
            self.web_view.takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &finished);
        }
    }
}

fn write_png(tiff: &[u8], out: &Path) -> Result<(), String> {
    let image = image::load_from_memory_with_format(tiff, image::ImageFormat::Tiff).map_err(|e| format!("cannot read the snapshot: {e}"))?;
    image.save_with_format(out, image::ImageFormat::Png).map_err(|e| format!("cannot write {}: {e}", out.display()))
}

#[derive(Default)]
struct SchemeState {
    tasks: Tasks,
    /// A task's address to its id, so `stopURLSchemeTask:` can find what it stops.
    ids: HashMap<usize, u64>,
}

struct Request {
    id: u64,
    key: usize,
    task: Retained<ProtocolObject<dyn WKURLSchemeTask>>,
    /// The project path, or the status that refuses the request.
    path: Result<String, u16>,
}

struct SchemeIvars {
    state: Rc<RefCell<SchemeState>>,
    requests: async_channel::Sender<Request>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KtrlrDriveSchemeHandler"]
    #[ivars = SchemeIvars]
    struct SchemeHandler;

    unsafe impl NSObjectProtocol for SchemeHandler {}

    unsafe impl WKURLSchemeHandler for SchemeHandler {
        #[unsafe(method(webView:startURLSchemeTask:))]
        fn start_task(&self, _web_view: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            let ivars = self.ivars();
            let path = unsafe { task.request().URL() }.and_then(|url| url.absoluteString()).map_or(Err(400), |url| serve::document_path(&url.to_string()).ok_or(404));
            let key = task_key(task);
            let id = {
                let mut state = ivars.state.borrow_mut();
                let id = state.tasks.start();
                state.ids.insert(key, id);
                id
            };
            ivars.requests.try_send(Request { id, key, task: task.retain(), path }).ok();
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stop_task(&self, _web_view: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            let mut state = self.ivars().state.borrow_mut();
            if let Some(id) = state.ids.remove(&task_key(task)) {
                state.tasks.stop(id);
            }
        }
    }
);

impl SchemeHandler {
    fn new(mtm: MainThreadMarker, ivars: SchemeIvars) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }
}

fn task_key(task: &ProtocolObject<dyn WKURLSchemeTask>) -> usize {
    std::ptr::from_ref(task).cast::<()>() as usize
}

/// Answers `task` with `response`, unless WebKit stopped it meanwhile.
fn deliver(state: &RefCell<SchemeState>, id: u64, key: usize, task: &ProtocolObject<dyn WKURLSchemeTask>, response: serve::Response) {
    let open = {
        let mut state = state.borrow_mut();
        state.ids.remove(&key);
        state.tasks.finish(id)
    };
    if !open {
        return;
    }
    let keys: Vec<Retained<NSString>> = response.headers.iter().map(|(name, _)| NSString::from_str(name)).collect();
    let values: Vec<Retained<NSString>> = response.headers.iter().map(|(_, value)| NSString::from_str(value)).collect();
    let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let headers = NSDictionary::from_retained_objects(&key_refs, &values);
    unsafe {
        let Some(url) = task.request().URL() else { return };
        let Some(http) =
            NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(NSHTTPURLResponse::alloc(), &url, response.status as isize, Some(&NSString::from_str("HTTP/1.1")), Some(&headers))
        else {
            return;
        };
        task.didReceiveResponse(&http);
        task.didReceiveData(&objc2_foundation::NSData::with_bytes(&response.body));
        task.didFinish();
    }
}

struct DelegateIvars {
    /// The document this view shows: the one navigation it may load itself.
    shown: String,
    events: WebEvents,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KtrlrDriveDelegate"]
    #[ivars = DelegateIvars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl WKNavigationDelegate for Delegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_policy(&self, _web_view: &WKWebView, action: &WKNavigationAction, handler: &block2::DynBlock<dyn Fn(WKNavigationActionPolicy)>) {
            let allowed = self.decide(action) == Decision::Allow;
            handler.call((if allowed { WKNavigationActionPolicy::Allow } else { WKNavigationActionPolicy::Cancel },));
        }
    }

    unsafe impl WKScriptMessageHandler for Delegate {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive_script_message(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // Only the comment world has the handler; the checks keep it so if a handler is ever added elsewhere.
            let (main_frame, world) = unsafe { (message.frameInfo().isMainFrame(), message.world().name().map(|n| n.to_string())) };
            if !main_frame || world.as_deref() != Some(bridge::WORLD) {
                return;
            }
            let body = unsafe { message.body() };
            if let Some(text) = body.downcast_ref::<NSString>()
                && let Some(parsed) = bridge::parse(&text.to_string())
            {
                (self.ivars().events.page)(parsed);
            }
        }
    }

    unsafe impl WKUIDelegate for Delegate {
        // A new window is never made: a `target=_blank` link goes to the browser, `window.open` does nothing.
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_web_view(&self, _web_view: &WKWebView, _configuration: &WKWebViewConfiguration, action: &WKNavigationAction, _features: &WKWindowFeatures) -> Option<Retained<WKWebView>> {
            self.decide(action);
            None
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker, ivars: DelegateIvars) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }

    /// Runs the navigation policy and the side effect of its decision; the caller only needs to
    /// know whether WebKit may load it.
    fn decide(&self, action: &WKNavigationAction) -> Decision {
        let ivars = self.ivars();
        let (url, main_frame, new_window, link_activated) = unsafe {
            let url = action.request().URL().and_then(|url| url.absoluteString()).map(|url| url.to_string()).unwrap_or_default();
            let target = action.targetFrame();
            (url, target.as_ref().is_some_and(|frame| frame.isMainFrame()), target.is_none(), action.navigationType() == WKNavigationType::LinkActivated)
        };
        let decision = policy::decide(&Nav { url: &url, main_frame, new_window, link_activated }, &ivars.shown);
        match &decision {
            Decision::OpenInBrowser(url) => links::open(&Target::Url(url.clone())),
            Decision::OpenDocument(path) => (ivars.events.open_document)(path.clone()),
            Decision::Allow | Decision::Deny => {}
        }
        decision
    }
}
