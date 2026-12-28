//! GPUI Shell — a scriptable application runtime built on `gpui-base`.
//!
//! > **Experimental:** scripting interfaces, Standard Runtime compatibility,
//! > capability semantics and module behavior may change between minor
//! > releases.
//!
//! The host owns rendering, layout, text editing, virtualization and system
//! capabilities; the script owns composition, presentation and business logic. See
//! `docs/gpui-shell.md` for the design this implements.
//!
//! # Cargo feature impact
//!
//! The JavaScript fluent-style surface is generated from GPUI's inspector
//! reflection table, including in release builds. This crate therefore enables
//! `gpui-base/inspector`, which Cargo unifies across the embedding application's
//! dependency graph.

// # The surface a host may rely on
//
// Everything `pub` here is a promise. That is the point of the list being
// short: a module published because one item across a crate boundary needed it
// is not thereby an interface, and the crate spent a while with `engine`,
// `spec`, `materialize` and `scope` open for exactly that reason — an external
// test needed them. Tests moved inside instead (`src/tests`), because an
// integration test is a consumer like any other and a reason to publish an
// internal representation is still a reason to publish it.
//
// **What a host may name.** `host::main`, `type_declarations`, `init`, the host
// module and capability types (`HostModule`, `Capabilities`, ...), `policy` for
// what a script may reach, `ShellRoot`, `ShellRuntime` and `ScriptView` for the
// window a script lives in, and the few helpers the app calls by name
// (`embedded`, `action`, `clicked`, `plugin`, `metrics`, `AppAssets`).
//
// **Crate-private.** Everything else, including the engine, the spec and
// materialize representation, `dock`, `host_modules`, `root`, `snapshot`, `view`
// and the `set_*` configuration entry points that only `host` calls.

pub(crate) mod a11y;
pub mod action;
pub(crate) mod assets;
pub(crate) mod capability;
pub mod clicked;
mod component;
mod component_callbacks;
mod input_tokens;
// HERDR: syntax highlighting shipped with script editors.
mod syntax;
pub(crate) use input_tokens::InlineTokenCallbacks;
pub use syntax::{SyntaxStyles, code_highlighter_factory, highlight_code, warm_syntax_set};
pub(crate) mod dependencies;
pub(crate) mod dock;
mod drag_paths;
pub mod embedded;
pub use drag_paths::DraggedPaths;
pub(crate) mod engine;
pub(crate) mod entities;
pub(crate) mod error;
pub mod host;
pub(crate) mod host_modules;
pub(crate) mod materialize;
pub mod metrics;
pub(crate) mod path;
pub mod plugin;
pub mod policy;
pub(crate) mod process;
pub(crate) mod root;
pub(crate) mod runtime;
pub mod scene_motion;
pub(crate) mod scope;
mod script_callback;
pub(crate) mod scroll;
pub(crate) mod snapshot;
pub(crate) mod spec;
pub(crate) mod storage;
pub(crate) mod style;
#[cfg(test)]
mod tests;
pub(crate) mod theme_tokens;
mod typings;
pub(crate) mod value;
pub(crate) mod view;
pub(crate) mod watch;
pub use watch::application_file_counts;

pub use assets::AppAssets;
#[cfg(test)]
pub(crate) use capability::HttpRequestGrant;
pub use capability::{Capabilities, ExecuteGrant, NetworkGrant};
pub use component::ComponentArgs;
pub(crate) use component_callbacks::{ComponentCallback, ComponentCallbackValue, ComponentDataValue, ComponentElementCallback};
pub use dependencies::{needs_dependencies, prepare_dependencies};
pub use engine::ShellRuntime;
pub use host_modules::{HostArguments, HostError, HostModule, HostObject, HostResult, HostValue, SharedValue};
pub use metrics::RuntimeMetrics;
pub use root::{ShellRoot, ToastRequest};
#[cfg(test)]
pub(crate) use runtime::clear_exit_handler;
pub(crate) use runtime::{failure_surface, on_exit_request, resolve_app_root};
pub use scope::{with_current, with_current_app};
pub use snapshot::RenderSnapshot;
pub use style::edit_distance;
pub use value::set_pixel_scale;
pub use view::ScriptView;
pub use watch::Watcher;

use std::path::PathBuf;

use gpui::App;

/// Returns the `gpui-kit.d.ts` text for the built-in components.
pub fn type_declarations() -> String {
    typings::declarations()
}

/// Grants an application its capabilities.
///
/// Nothing is permitted until this is called: a script gets no file, storage,
/// clipboard or process access by default (design doc §5.7). The host decides,
/// because only the host knows how much the code it is about to run is trusted.
///
/// The grant lives above the engine seam, so no engine can be built that
/// quietly ignores it. It sets the *default* policy — what a call inherits when
/// nothing narrower is in force. A host running several applications at once
/// gives each its own [`policy::Policy`] instead, so that two of them can hold
/// two grants at the same time.
pub(crate) fn set_capabilities(capabilities: Capabilities) {
    capability::install(capabilities);
}

/// Names the application, and puts its data where that name says.
///
/// **This is how a host should place storage.** The bundle id is the
/// application's identity, so its data survives the directory being renamed,
/// moved, or replaced by an upgrade — which is what a user means by "my
/// settings". Keying on the path instead means an upgrade silently starts the
/// user over.
///
/// The id is the host's to decide and the runtime does not go looking for it in
/// a file: only the layer that installed the application knows what it is
/// called, and a runtime that read it out of a manifest of its own choosing
/// would be claiming authority over something it does not own.
///
/// Returns the directory it chose, because a host that grants filesystem access
/// needs to name it. The store is one file inside, which leaves room for other
/// per-application state later.
///
/// The id also becomes the namespace this application's dock panels persist
/// under — `shell:<id>/<panel>` — for the same reason it places storage: a
/// layout file has to find the panel again after a restart, and only a name
/// survives a move.
///
/// ```rust,ignore
/// let data = ktrlr_shell::set_bundle_id("com.example.notes")?;
/// ktrlr_shell::set_capabilities(Capabilities::new().write_roots([data]));
/// ```
///
/// A host running a directory it was pointed at — a command line, a dev
/// server — has no such name, and passing the path is right there: the path is
/// the identity while you are editing something. [`bundle_id_for_path`] builds
/// one.
///
/// Fails when the id could reach outside the data directory: it is joined onto
/// it, so `a-z`, `0-9`, `.`, `-`, `_` and no `..`.
pub(crate) fn set_bundle_id(id: &str) -> anyhow::Result<PathBuf> {
    let directory = runtime::app_data_dir(id)?;
    set_storage_path(directory.join("store.json"));
    // The same name namespaces the application's dock panels. Storage and a
    // persisted layout are the two things that have to survive a restart under
    // a name rather than a path, so they take the name from one place.
    policy::update_default(|policy| policy.with_application(id));
    Ok(directory)
}

/// A bundle id for a directory that has no name of its own.
///
/// The directory name with a digest of its full path: the same directory always
/// reaches the same data, and two never collide — including two checkouts of one
/// source, which really are two installations of something being edited.
pub(crate) fn bundle_id_for_path(root: &std::path::Path) -> String {
    runtime::path_identity(root)
}

/// Points `localStorage` at an exact file.
///
/// The mechanism under [`set_bundle_id`], which is what a host should normally
/// call. This is for a host that places its own data — a test, or an embedder
/// with its own layout.
///
/// Storage is per application, and the host chooses where that is — an
/// application cannot name its own storage location, or two applications could
/// collide on purpose. Like [`set_capabilities`], this configures the default
/// policy.
pub(crate) fn set_storage_path(path: PathBuf) {
    engine::set_storage_path(path);
}

/// Relaxes the sandbox for a development session.
///
/// Restores `eval` and unfreezes the built-in prototypes, which a REPL needs
/// and a shipped application must not have.
pub(crate) fn set_development_mode(enabled: bool) {
    engine::set_development_mode(enabled);
}

/// How the host finishes a mod's Markdown `TextView`; see [`set_markdown_host`].
pub(crate) type MarkdownHostFn = std::rc::Rc<dyn Fn(gpui_base::TextView, &mut App) -> gpui_base::TextView>;

pub(crate) struct MarkdownHost(pub(crate) MarkdownHostFn);

impl gpui::Global for MarkdownHost {}

/// Runs `finish` on every Markdown `TextView` a mod builds, before the mod's own options, so a
/// mod's Markdown renders as the host's does (its fences, highlighted code, copy buttons).
/// Without it a mod gets Base's plain Markdown.
pub fn set_markdown_host(cx: &mut App, finish: impl Fn(gpui_base::TextView, &mut App) -> gpui_base::TextView + 'static) {
    cx.set_global(MarkdownHost(std::rc::Rc::new(finish)));
}

/// Initializes the base layer and style reflection table.
///
/// Must be called once at application startup, before any script runs.
pub fn init(cx: &mut App) {
    gpui_base::init(cx);
    // KTRLR (H1): pin global layout direction to LTR regardless of system
    // locale so sliders, input arrow keys/selection, and rich-text alignment
    // match master. Paragraph BiDi alignment (unicode_bidi::get_base_direction)
    // still derives from each paragraph's own text independently.
    gpui_base::LayoutDirection::Ltr.set_global(cx);
    style::init();
}

#[cfg(test)]
mod init_tests {
    use gpui::TestAppContext;

    #[gpui::test]
    fn shell_init_installs_the_base_globals_without_a_component_catalog(cx: &mut TestAppContext) {
        cx.update(super::init);

        cx.read(|cx| assert!(cx.has_global::<gpui_base::Theme>()));
    }

    #[gpui::test]
    fn shell_init_pins_layout_direction_to_ltr_for_sliders_and_inputs(cx: &mut TestAppContext) {
        use gpui::{AppContext as _, Axis, Bounds, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Render, Window, div, point, px, size};
        use gpui_base::{
            LayoutDirection,
            input::{Input, InputState},
            slider::{SliderState, SliderValue},
        };

        struct InputHost {
            input: Entity<InputState>,
        }
        impl Render for InputHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().child(Input::new(&self.input))
            }
        }

        // Simulate a system locale that resolved to RTL before shell init runs.
        cx.update(|cx| {
            LayoutDirection::Rtl.set_global(cx);
            assert_eq!(LayoutDirection::global(cx), LayoutDirection::Rtl);
            super::init(cx);
            assert_eq!(LayoutDirection::global(cx), LayoutDirection::Ltr);
        });

        let (host, vcx) = cx.add_window_view(|window, cx| InputHost { input: cx.new(|cx| InputState::new(window, cx).default_value("abcd")) });

        // Slider drag at x=0 must match master (5.0 / 0.0), not mirrored RTL (105.0 / 1.0).
        let (value, percentage) = vcx.update(|window, cx| {
            let slider = cx.new(|_| SliderState::new().min(3.).max(103.).step(5.));
            slider.update(cx, |state, cx| {
                state.set_bounds(Bounds::new(point(px(0.), px(0.)), size(px(100.), px(10.))));
                state.update_value_by_position(Axis::Horizontal, point(px(0.), px(0.)), false, window, cx);
            });
            let state = slider.read(cx);
            (state.value(), state.percentage())
        });
        assert_eq!(value, SliderValue::Single(5.));
        assert_eq!(percentage, 0.0..0.0);

        // Left arrow in "abcd" at byte 2 must move to byte 1, not mirrored RTL byte 3.
        let input = vcx.update(|window, cx| {
            let input = host.read(cx).input.clone();
            let focus = input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            input.update(cx, |state, cx| state.set_selected_range(2..2, cx));
            window.draw(cx).clear(cx);
            input
        });
        vcx.simulate_keystrokes("left");
        let cursor = vcx.update(|_, cx| input.read(cx).cursor());
        assert_eq!(cursor, 1);
    }
}
