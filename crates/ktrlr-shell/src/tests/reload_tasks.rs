//! What a script application's tasks do across a reload and between copies.
//!
//! A mod is shown as several copies of one application and reloaded in place
//! on every save. Work started by a copy belongs to that copy, and work started
//! by a replaced build ends with it.

use crate::{HostModule, HostValue, ScriptView, ShellRuntime};
use gpui::{Entity, IntoElement as _, TestAppContext, VisualTestContext};
use std::{cell::Cell, ops::Deref as _, path::PathBuf, rc::Rc, time::Duration};

struct Empty;

impl gpui::Render for Empty {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        gpui::Empty
    }
}

struct App {
    runtime: Rc<ShellRuntime>,
    context: VisualTestContext,
    directory: PathBuf,
    revision: Rc<Cell<u64>>,
}

impl App {
    fn new(cx: &mut TestAppContext, name: &str, source: &str) -> Self {
        cx.update(crate::init);
        let runtime = ShellRuntime::new_isolated().expect("runtime");
        let revision = Rc::new(Cell::new(0));
        let provider = revision.clone();
        runtime.set_source_revision_provider(move |_| Some(provider.get()));
        cx.update(|cx| runtime.set_global(cx));
        let directory = std::env::temp_dir().join(format!("gpui-shell-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("application directory");
        std::fs::write(directory.join("main.js"), source).expect("source");
        let window = cx.add_window(|_, _| Empty);
        let context = VisualTestContext::from_window(*window.deref(), cx);
        Self { runtime, context, directory, revision }
    }

    /// Copies of one loaded application, like one mod shown in several blocks.
    fn copies(&mut self, count: usize) -> Vec<Entity<ScriptView>> {
        let (runtime, directory) = (self.runtime.clone(), self.directory.clone());
        self.context.update(|window, cx| {
            (0..count)
                .map(|_| {
                    let view_type = runtime.load_app(&directory, "main.js").expect("load");
                    runtime.instantiate_view(&view_type, window, cx).expect("instantiate")
                })
                .collect()
        })
    }

    fn save(&mut self, view: &Entity<ScriptView>, source: &str) -> anyhow::Result<()> {
        std::fs::write(self.directory.join("main.js"), source).expect("source");
        self.revision.set(self.revision.get() + 1);
        let (runtime, directory) = (self.runtime.clone(), self.directory.clone());
        self.context.update(|window, cx| crate::watch::reload(&runtime, view, &directory, "main.js", window, cx))
    }

    fn settle(&mut self) {
        self.context.executor().advance_clock(Duration::from_millis(50));
        self.context.run_until_parked();
    }

    fn text(&mut self, view: &Entity<ScriptView>) -> String {
        let drawn = view.clone();
        self.context.draw(gpui::Point::default(), gpui::size(gpui::px(400.), gpui::px(300.)), move |_, _| drawn.into_any_element());
        self.context.update(|_, cx| view.read(cx).snapshot().map(crate::RenderSnapshot::debug_tree).unwrap_or_default())
    }

    fn dirty(&mut self, view: &Entity<ScriptView>) -> bool {
        view.read_with(&self.context, |view, _| view.is_dirty())
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// A promise every copy shares, settled by `fire()`, and a trace the view shows.
const SHARED: &str = r#"
globalThis.trace ??= [];
globalThis.gate ??= (() => { const g = {}; g.p = new Promise((r) => (g.r = r)); return g; })();
globalThis.fire = () => {
  const settle = globalThis.gate.r;
  globalThis.gate.p = new Promise((r) => (globalThis.gate.r = r));
  settle();
};
"#;

fn waiting_loop(build: u32) -> String {
    format!(
        "import {{ View }} from \"gpui-kit\";\n{SHARED}\n\
         export default class Probe extends View {{\n\
           init(_props, cx) {{\n\
             cx.spawn(async (cx) => {{\n\
               for (;;) {{ await globalThis.gate.p; cx.notify(); globalThis.trace.push(\"build{build}\"); }}\n\
             }});\n\
             if ({build} > 1) cx.timer.after(10, () => globalThis.fire());\n\
           }}\n\
           render() {{ return `trace:${{globalThis.trace.join(\",\")}}`; }}\n\
         }}\n"
    )
}

#[gpui::test]
fn a_replaced_builds_loop_stops_at_its_next_cx_call(cx: &mut TestAppContext) {
    let mut app = App::new(cx, "replaced-loop", &waiting_loop(1));
    let view = app.copies(1).remove(0);
    app.save(&view, &waiting_loop(2)).expect("reload");
    app.settle();

    let text = app.text(&view);
    assert!(text.contains("trace:build2"), "the new build's loop must run: {text}");
    assert!(!text.contains("build1"), "the replaced build's loop must not run on: {text}");
}

#[gpui::test]
fn a_task_redraws_the_copy_that_started_it(cx: &mut TestAppContext) {
    let source = format!(
        "import {{ View }} from \"gpui-kit\";\n{SHARED}\n\
         export default class Copy extends View {{\n\
           init(_props, cx) {{\n\
             this.number = globalThis.copies = (globalThis.copies ?? 0) + 1;\n\
             if (this.number === 1) cx.spawn(async (cx) => {{ for (;;) {{ await globalThis.gate.p; cx.notify(); }} }});\n\
             else cx.timer.after(10, () => globalThis.fire());\n\
           }}\n\
           render() {{ return `copy ${{this.number}}`; }}\n\
         }}\n"
    );
    let mut app = App::new(cx, "owner-notify", &source);
    let copies = app.copies(2);
    let (first, second) = (&copies[0], &copies[1]);
    app.text(first);
    app.text(second);
    assert!(!app.dirty(first) && !app.dirty(second));

    app.settle();

    assert!(app.dirty(first), "the copy whose task called cx.notify() must redraw");
    assert!(!app.dirty(second), "the copy that happened to wake the task must not");
}

#[gpui::test]
fn a_timer_that_stops_itself_still_redraws(cx: &mut TestAppContext) {
    let source = "import { View } from \"gpui-kit\";\n\
         export default class Clock extends View {\n\
           init(_props, cx) {\n\
             this.ticks = 0;\n\
             this.timer = cx.timer.every(10, (cx) => { this.ticks++; this.timer.cancel(); cx.notify(); });\n\
           }\n\
           render() { return `ticks:${this.ticks}`; }\n\
         }\n";
    let mut app = App::new(cx, "self-cancel", source);
    let view = app.copies(1).remove(0);
    app.text(&view);
    app.settle();
    assert!(app.dirty(&view), "cancelling its own timer must not take the handler's cx.notify() with it");
    assert!(app.text(&view).contains("ticks:1"));
}

#[gpui::test]
fn owner_this_is_the_view_during_a_reloads_init(cx: &mut TestAppContext) {
    let source = |caption: &str| {
        format!(
            "import {{ View }} from \"gpui-kit\";\n\
             export default class Owned extends View {{\n\
               init(_props, cx) {{\n\
                 cx.spawn(async () => {{}}, {{ owner: this }});\n\
                 cx.timer.every(60_000, () => {{}}, {{ owner: this }});\n\
               }}\n\
               render() {{ return \"{caption}\"; }}\n\
             }}\n"
        )
    };
    let mut app = App::new(cx, "owner-this", &source("first"));
    let view = app.copies(1).remove(0);
    app.save(&view, &source("second")).expect("{ owner: this } must name the view being reloaded");
    assert!(app.text(&view).contains("second"));
}

#[gpui::test]
fn the_first_command_after_a_reload_reaches_the_new_build(cx: &mut TestAppContext) {
    let (send, inbox) = async_channel::unbounded::<String>();
    crate::policy::update_default(|policy| {
        policy
            .with_host_module(HostModule::new("inbox").async_function("next", move |_| {
                let inbox = inbox.clone();
                Ok(async move { inbox.recv().await.map(HostValue::Str).map_err(|e| crate::HostError::new(e.to_string())) })
            }))
            .expect("`inbox` is free")
    });

    let source = |build: u32| {
        format!(
            "import {{ View }} from \"gpui-kit\";\n\
             import {{ next }} from \"inbox\";\n\
             globalThis.got ??= [];\n\
             export default class Listener extends View {{\n\
               init(_props, cx) {{\n\
                 cx.spawn(async (cx) => {{ for (;;) {{ const c = await next(); globalThis.got.push(`build{build}:${{c}}`); cx.notify(); }} }});\n\
               }}\n\
               render() {{ return `got:${{globalThis.got.join(\",\")}}`; }}\n\
             }}\n"
        )
    };
    let mut app = App::new(cx, "first-command", &source(1));
    let view = app.copies(1).remove(0);
    app.settle();
    app.save(&view, &source(2)).expect("reload");
    app.settle();

    send.send_blocking("ping".into()).expect("send");
    app.settle();

    let text = app.text(&view);
    crate::policy::set_default(crate::policy::Policy::new());
    assert!(text.contains("got:build2:ping"), "the first command was lost: {text}");
}

/// A copy that closes with a timer running is expected to leave it: only a reload, where the new build must start its
/// work again from init(), says what it stranded, and names the application. One closing menu or popup once logged
/// "a reload stranded" each time.
#[gpui::test]
fn only_a_reload_reports_stranded_tasks_and_names_the_application(cx: &mut TestAppContext) {
    let source = "import { View } from \"gpui-kit\";\n\
                  export default class Ticker extends View {\n\
                    init(_props, cx) { cx.timer.every(1000, () => {}); }\n\
                    render() { return \"tick\"; }\n\
                  }\n";
    let mut app = App::new(cx, "stranded-log", source);
    let directory = app.directory.clone();
    let logged = capture_logs(|| {
        let closed = app.copies(1).remove(0);
        app.settle();
        drop(closed);
        app.settle();
    });
    assert!(!logged.contains("stranded"), "closing a copy is not a reload: {logged}");

    let logged = capture_logs(|| {
        let view = app.copies(1).remove(0);
        app.settle();
        app.save(&view, &source.replace("tick", "tock")).expect("reload");
        app.settle();
    });
    assert_eq!(logged.matches("stranded script tasks").count(), 1, "{logged}");
    assert!(logged.contains(&format!("reloading {} stranded", directory.display())) && logged.contains("cx.timer.every"), "{logged}");
}

thread_local! {
    static CAPTURED: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

/// Returns what `run` logged on this thread.
///
/// A thread-local `with_default` subscriber is not enough here: the sibling reload tests hit the same `warn!` on
/// other threads with no subscriber, and tracing's process-wide callsite cache then drops this thread's event about
/// half the time. One global subscriber, installed once, keeps every callsite enabled and writes only to the thread
/// that is capturing.
fn capture_logs(run: impl FnOnce()) -> String {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let subscriber = tracing_subscriber::fmt().with_writer(|| ThreadLog).with_ansi(false).finish();
        tracing::subscriber::set_global_default(subscriber).expect("no other global subscriber in the ktrlr-shell tests");
    });
    CAPTURED.with_borrow_mut(|captured| *captured = Some(Vec::new()));
    run();
    let bytes = CAPTURED.with_borrow_mut(Option::take).unwrap_or_default();
    String::from_utf8(bytes).expect("UTF-8 log")
}

struct ThreadLog;

impl std::io::Write for ThreadLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        CAPTURED.with_borrow_mut(|captured| captured.as_mut().map(|captured| captured.extend_from_slice(bytes)));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
