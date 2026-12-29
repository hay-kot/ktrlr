// Windows: a window app, but tests inherit Cargo's console for their child processes.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod action_dialog;
mod actions;
mod active_app;
mod address;
mod agent_actions;
mod agent_toast;
mod app_log;
mod ask_card;
mod badge;
mod bench;
mod build_info;
mod closed_tabs;
mod commands;
mod confirm;
mod control;
mod conversation_attachments;
mod conversation_completions;
mod conversation_draft;
mod conversation_image;
mod conversation_view;
mod core_bin;
mod create_dialog;
mod daemon;
mod daily_count;
mod desktop_notify;
mod dev_icon;
mod diagnostics;
mod diff_view;
mod drive_view;
mod editor;
mod events;
mod features;
mod file_link;
mod files;
mod flow_view;
mod folder_git;
mod history;
mod inbox_view;
mod input_latency;
mod item_edit;
mod keys;
mod launch_log;
mod launch_prefetch;
mod launchers;
mod layout;
mod layout_ids;
mod layout_sync;
mod links;
mod machine_prompt;
mod machine_scope;
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod macos;
#[cfg(target_os = "macos")]
mod macos_check;
mod markdown;
mod mirror;
mod mirror_sync;
mod mod_files;
#[cfg(test)]
mod mod_schema;
mod model;
mod mods;
mod nav;
mod needs_you;
mod new_session;
mod open_requests;
mod pages;
mod pair_phone;
mod persist;
mod place;
mod plugin_picker;
mod plugin_toasts;
mod process_cwd;
mod programs;
mod question_card;
mod record;
mod remote_shell;
mod renames;
mod repo_checkout;
mod run_view;
mod runs_view;
mod session_risk;
mod session_spaces;
mod session_tags;
mod sessions;
mod settings;
mod setup;
mod sharing;
mod sidebar_list;
mod sound;
mod spawn;
mod sprites;
mod status;
#[cfg(test)]
mod swift_gen;
mod tab_label;
mod tasks_view;
mod terminal;
mod terminal_name;
mod text_search;
mod ui;
mod ui_stack;
mod ui_watch;
mod update;
mod update_notes;
mod views;
mod vt;
mod window;
mod workspace_view;
mod wsl;

use gpui::*;

const HELP: &str = "\
ktrlr: the Ktrlr desktop app. With no arguments it opens the window.

Usage:
  ktrlr                        open the window
  ktrlr ktrlr://file/<machine>/<path>
                               open a file link, in the running window if there is one
  ktrlr ls                     sessions, their tabs and terminals, in the open window
  ktrlr do <command> [args]    run a command: --name api --argv '[\"pi\"]', or one JSON object
  ktrlr commands               every command, its arguments, what it does
  ktrlr status                 what the window shows, and any errors
  ktrlr diagnostics [file]     a file of slow-input and UI pause lines to send with a report
  ktrlr shot [file.png]        save the current window frame (default: ktrlr-shot.png)
  ktrlr record <secs> [file.mp4] [--fps n]
                               record the window with ffmpeg, plus a poster .png
  ktrlr check <mod folder>     load a mod once and report what's wrong
  ktrlr --skill                Agent Skill: driving the window, and where hc fits
  ktrlr --version

The terminals run in herdr-core (`hc`), which keeps them alive when the
window closes. `hc --help`: start, read, wait on and talk to terminals and
agents. The app shows them and arranges them in sessions and tabs.

Home: ~/.config/ktrlr (KTRLR_APP_HOME picks another; a dev build uses ~/.config/ktrlr-dev).
";

// An inline test module, so tests/multi_machine.rs does not count these scratch folders as the app's disk use.
#[cfg(test)]
use test_dirs::{TestScratch, test_scratch, test_tmp};

#[cfg(test)]
mod test_dirs {
    /// The folder tests put their scratch data in: `KTRLR_TEST_TMPDIR` if set, else the system temp folder, which macOS
    /// clears by itself. On Linux /var/tmp, because /tmp is often in memory there.
    pub(crate) fn test_tmp() -> std::path::PathBuf {
        std::env::var_os("KTRLR_TEST_TMPDIR").map_or_else(|| if cfg!(target_os = "linux") { "/var/tmp".into() } else { std::env::temp_dir() }, Into::into)
    }

    /// A scratch folder, removed when dropped.
    pub(crate) struct TestScratch(std::path::PathBuf);

    impl std::ops::Deref for TestScratch {
        type Target = std::path::PathBuf;

        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }

    impl AsRef<std::path::Path> for TestScratch {
        fn as_ref(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl AsRef<std::ffi::OsStr> for TestScratch {
        fn as_ref(&self) -> &std::ffi::OsStr {
            self.0.as_os_str()
        }
    }

    impl TestScratch {
        /// The same folder under the name the system reports for it: the temp folder is behind a link on macOS.
        pub(crate) fn canonical(mut self) -> Self {
            self.0 = self.0.canonicalize().unwrap();
            self
        }
    }

    impl Drop for TestScratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// An empty folder `ktrlr-<name>-<pid>` under [`test_tmp`], left from no earlier run.
    pub(crate) fn test_scratch(name: &str) -> TestScratch {
        let dir = test_tmp().join(format!("ktrlr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TestScratch(dir)
    }

    #[test]
    fn a_scratch_folder_goes_with_its_guard() {
        let scratch = test_scratch("guard");
        let dir = scratch.clone();
        std::fs::write(dir.join("file"), "x").unwrap();
        drop(scratch);
        assert!(!dir.exists());
    }
}

/// A Windows window app has no console: answers to `ktrlr ls` and the
/// like go to the terminal it was started from. Output already piped (agents,
/// scripts) keeps its pipes.
#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE};
    // Attaching would point the output at the console instead of the pipe or file.
    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if out.is_null() || out == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

fn link_check_path(args: &[String]) -> Option<&std::path::Path> {
    let mut paths = args.iter().filter(|arg| !matches!(arg.as_str(), "--print-spec" | "--watch" | "--dev"));
    let path = paths.next()?;
    (!path.starts_with('-') && paths.next().is_none()).then(|| std::path::Path::new(path))
}

fn prepare_wsl_check() -> Result<(), String> {
    if !cfg!(windows) || !settings::path().try_exists().map_err(|e| e.to_string())? {
        return Ok(());
    }
    let Ok(choices) = settings::load_connection_choices() else { return Ok(()) };
    wsl::init(choices.wsl);
    launch_log::mark("connection_choices", "");
    if let Some(distro) = wsl::active() {
        // A check runs real mod operations. Never fall back to an unvalidated `hc`.
        let bin = core_bin::find(choices.core.as_deref())?.ok_or_else(|| format!("No guest herdr-core found in WSL ({distro}); install it in Setup before checking mods."))?;
        core_bin::use_core(bin);
    }
    Ok(())
}

/// Overrides an `HC_SESSION` inherited from a shell, so ktrlr's terminals never
/// mix with another herdr-core client's. A dev build first moves to its own home and core session.
fn use_ktrlr_core_session() {
    let set = |key: &str| std::env::var_os(key).is_some_and(|v| !v.is_empty());
    let config = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(std::path::PathBuf::from).unwrap_or_else(|| std::env::home_dir().unwrap_or_else(|| "/".into()).join(".config"));
    for (key, value) in build_info::dev_env(build_info::dev().is_some(), set, &config) {
        // SAFETY: first thing in main, before any other thread starts.
        unsafe { std::env::set_var(key, value) };
    }
    // SAFETY: as above.
    unsafe { std::env::set_var("HC_SESSION", core_client::pin::session_name()) };
}

fn main() {
    launch_log::start();
    #[cfg(target_os = "macos")]
    vt::use_window_option_as_alt();
    use_ktrlr_core_session();
    let args: Vec<String> = std::env::args().collect();
    #[cfg(target_os = "macos")]
    macos_check::startup(&args);
    #[cfg(windows)]
    if args.len() > 1 {
        attach_console();
    }
    // `ktrlr check <mod>` / `ktrlr types <mod>`: gpui-shell's own checker, with Ktrlr's module installed.
    if matches!(args.get(1).map(String::as_str), Some("check" | "types")) {
        if args[1] == "check"
            && let Err(error) = prepare_wsl_check()
        {
            eprintln!("ktrlr check: {error}");
            std::process::exit(1);
        }
        mods::install_check_policy();
        if args[1] == "check"
            && let Some(path) = link_check_path(&args[2..])
        {
            let dir = if path.is_file() { path.parent().unwrap_or(path) } else { path };
            for warning in mods::view_icon_warnings(dir) {
                eprintln!("ktrlr check: warning: {warning}");
            }
            match mods::check_link_mod(dir) {
                Ok(true) if dir.join("link.js").is_file() && !dir.join("main.js").is_file() => {
                    println!("check passed: {}", dir.display());
                    return;
                }
                Ok(_) => {}
                Err(error) => {
                    eprintln!("ktrlr check: {error:#}");
                    std::process::exit(1);
                }
            }
        }
        ktrlr_shell::host::main();
        return;
    }
    if matches!(args.get(1).map(String::as_str), Some("do" | "status" | "ls" | "commands" | "shot" | "record")) {
        std::process::exit(control::client(&args[1..]));
    }
    // Anything else from a shell answers in the shell; only a bare launch opens the window.
    match args.get(1).map(String::as_str) {
        // Already open on this home: that window comes to the front.
        None if control::raise_running() => return,
        None => {}
        // A desktop that opens a ktrlr link starts `ktrlr <link>` (Linux: the .desktop file's x-scheme-handler).
        Some(link) if file_link::is_link(link) => {
            if control::open_link_in_running(link) {
                return;
            }
            file_link::deliver(vec![link.to_owned()]);
        }
        Some("-h" | "--help" | "help") => return print!("{HELP}"),
        Some("--skill") => return print!("{}", include_str!("SKILL.md")),
        Some("diagnostics") => {
            return match diagnostics::run(&args[2..], &mods::daemon_paths().data_home) {
                Ok(path) => println!("wrote {}", path.display()),
                Err(error) => {
                    eprintln!("ktrlr diagnostics: {error}");
                    std::process::exit(1);
                }
            };
        }
        Some("-V" | "--version" | "version") => {
            return match build_info::dev() {
                Some(dev) => println!("ktrlr {} ({})", env!("CARGO_PKG_VERSION"), dev.label()),
                None => println!("ktrlr {}", env!("CARGO_PKG_VERSION")),
            };
        }
        Some(other) => {
            eprint!("ktrlr: unknown argument {other:?}\n\n{HELP}");
            std::process::exit(2);
        }
    }

    #[cfg(target_os = "macos")]
    core_bin::fill_path();
    init_logging();
    launch_log::mark("logging", "");

    update::leave_install_folder();
    if update::apply_on_startup() {
        return;
    }
    // Mods' first exec should not wait for the person's shell to start.
    core_bin::start_login_env();
    // The first code block would otherwise pay the syntax set's slow first load on the UI thread.
    let _ = ktrlr_shell::warm_syntax_set();
    launch_log::mark("apply_on_startup", "");

    // A first start sizes the app to the screen and the system's text size.
    let fresh = !settings::path().exists();
    // Writes the default settings.json on a first start.
    let _ = settings::load_person();
    launch_log::mark("settings", "");
    // The core people installed; without one, the setup screen installs it.
    let choices = settings::load_connection_choices().unwrap_or_default();
    wsl::init(choices.wsl);
    // Starting the core and its hello take tens of milliseconds: they run beside the rest of the start, until the
    // app is built.
    let connecting: Result<std::thread::JoinHandle<CoreStart>, CoreStart> = match core_bin::find(choices.core.as_deref()) {
        Err(error) => Err(Err(setup::Need::Connect(error))),
        Ok(None) => Err(Err(setup::Need::Install)),
        Ok(Some(bin)) => {
            core_bin::use_core(bin);
            std::thread::Builder::new().name("core-connect".into()).spawn(connect_core).map_err(|_| connect_core())
        }
    };
    #[cfg(target_os = "macos")]
    core_bin::install_cli_link();
    launch_log::mark("cli_link", "");
    // Before the daemon thread: its hello names the channel, and the first start of an installed release writes one.
    update::settle_channel();
    daemon::start();
    launch_log::mark("daemon_thread", "");
    update::start();
    launch_log::mark("update_start", "");
    daily_count::start();
    bench::start();
    for problem in mods::write_workspace() {
        eprintln!("ktrlr: cannot set up {}: {problem}", mods::app_dir().display());
    }
    launch_log::mark("mods_workspace", "");
    window::prepare_layouts();

    let app = gpui_platform::application()
        // Mods run programs already; the user's own links (dotfiles, Nix) may point out.
        .with_assets(ktrlr_shell::AppAssets::new(mods::app_dir()).following_links().redirecting(mods::plugin_asset));
    // Registered before run: a link that launches the app arrives during launch, before any window.
    app.on_open_urls(file_link::deliver);
    launch_log::mark("app_built", "");
    let core = connecting.map_or_else(|ready| ready, |thread| thread.join().unwrap_or_else(|_| Err(setup::Need::Connect("connecting to herdr-core failed unexpectedly".into()))));
    launch_log::mark("core_joined", "");
    if let Ok(core) = &core {
        launch_prefetch::start(core.clone());
        update::after_update(core.clone());
    }
    gpui::set_svg_fonts(gpui::SvgFonts { data: settings::BUNDLED_FONTS, sans_serif: settings::DEFAULT_UI_FONT, monospace: settings::DEFAULT_FONT });
    app.run(move |cx| {
        launch_log::mark("app_running", "");
        ui_watch::start(cx);
        let fonts = settings::BUNDLED_FONTS.iter().map(|f| std::borrow::Cow::Borrowed(*f)).collect();
        if let Err(e) = cx.text_system().add_fonts(fonts) {
            tracing::warn!("bundled fonts not loaded: {e:#}");
        }
        launch_log::mark("fonts_bundled", "");
        settings::load_home_fonts(cx.text_system());
        launch_log::mark("fonts_home", "");
        settings::list_fonts_in_background(cx.text_system().clone());
        mods::init(cx);
        launch_log::mark("mods_init", "");
        markdown::mermaid::Diagrams::install(cx);
        launch_log::mark("mermaid", "");
        // Not restarted for it: the update goes in when the app quits.
        cx.on_app_quit(|cx| {
            if let Some(active) = wsl::active()
                && settings::load_connection_choices().is_ok_and(|choices| choices.wsl.as_deref() != Some(active))
            {
                wsl::keep_awake(false);
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
            // Where the window was, for the next start (a quit never asks the window).
            for w in cx.windows() {
                if let Some(w) = w.downcast::<window::AppWindow>() {
                    let _ = w.update(cx, |this, window, cx| {
                        this.drain_documents(window, cx);
                        this.close_mods_now(deadline, window, cx);
                        place::save(window, cx);
                    });
                }
            }
            mods::finish_shared();
            window::finish_view_saves();
            conversation_draft::finish();
            let disk = std::time::Instant::now() + std::time::Duration::from_secs(2);
            window::layout_files::finish(disk.saturating_duration_since(std::time::Instant::now()));
            // Another disk can hold settings.json, so it gets a moment also when the layouts used up the time.
            settings::finish_person_changes(disk.saturating_duration_since(std::time::Instant::now()).max(std::time::Duration::from_millis(250)));
            let _ = update::apply();
            async {}
        })
        .detach();
        #[cfg(target_os = "macos")]
        macos::init(cx);
        launch_log::mark("macos_init", "");
        if fresh {
            let width = cx.primary_display().map(|d| f32::from(d.bounds().size.width));
            let zoom = settings::first_zoom(width);
            if zoom != 1.0 {
                let _ = settings::write_person(&settings::Person { zoom, ..Default::default() });
            }
        }
        let requests = mods::install_policy();
        launch_log::mark("mods_policy", "");
        if let Some(tx) = mods::request_sender() {
            control::listen(tx);
        }
        match core {
            Ok(core) => open_main(core, requests, cx),
            Err(need) => {
                // The main window builds the menus once its layout and keys are read; this screen has neither.
                #[cfg(target_os = "macos")]
                macos::refresh_menus(cx);
                setup::open(need, requests, cx)
            }
        }
    });
}

type CoreStart = Result<std::sync::Arc<core_client::Core>, setup::Need>;

fn connect_core() -> CoreStart {
    let connected = core_bin::connect();
    launch_log::mark("core_connected", if connected.is_ok() { "ok" } else { "error" });
    match connected {
        // One that can't serve this app gets the screen that fixes it.
        Ok(core) => core_client::compat::check(&core.hello).map(|()| core).map_err(setup::Need::Fix),
        Err(e) => {
            eprintln!("ktrlr: {e:#}");
            Err(setup::Need::connection(e))
        }
    }
}

/// The main window, on a connected core.
pub fn open_main(core: std::sync::Arc<core_client::Core>, requests: async_channel::Receiver<mods::Request>, cx: &mut App) {
    let (window_bounds, display_id) = place::initial(cx);
    let options = WindowOptions {
        window_bounds: Some(window_bounds),
        display_id,
        // macOS: always see-through, so a layout can draw its own title bar
        // live; the app drags the window (window/titlebar.rs).
        titlebar: Some(TitlebarOptions {
            title: Some(build_info::window_title(None).into()),
            // Windows: hidden for good (it can't change live); the app draws it.
            appears_transparent: cfg!(any(target_os = "macos", windows)),
            traffic_light_position: cfg!(target_os = "macos").then(|| point(px(12.0), px(7.0))),
        }),
        app_owns_titlebar_drag: cfg!(target_os = "macos"),
        // Linux: open with the title bar the shipped layouts draw. Turning the
        // system's off on the first render, while KWin maps the window, shrinks
        // it to 20x20; turning it on later (a "system" layout) is fine.
        window_decorations: Some(WindowDecorations::Client),
        // Ktrlr Dev and other side-by-side builds get their own dock icon.
        app_id: Some(std::env::var("KTRLR_APP_ID").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "ktrlr".into())),
        focus: !control::opens_inactive(),
        ..Default::default()
    };
    launch_log::mark("open_window", "");
    cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| window::AppWindow::new(core, requests, window, cx));
        launch_log::mark("window_built", "");
        view
    })
    .expect("cannot open the Ktrlr window");
    if !control::opens_inactive() {
        cx.activate(true);
    }
}

/// Logs a panic through tracing, with its thread and place, before the default hook prints it, so it reaches the log
/// with a timestamp beside the lines that led to it.
/// Logs to stderr and to `app.log` in the data home. Without the file, the app still logs to stderr.
fn init_logging() {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    let filter = tracing_subscriber::EnvFilter::try_from_env("KTRLR_APP_LOG")
        // Keep gpui_shell=info for JS console logs (SCRIPT_TARGET = "gpui_shell::script").
        // usvg and simplecss report each element of an SVG they skip (a zero-width rect, an `@keyframes` rule) every time
        // one is parsed. The diagrams the app draws carry such elements and look right without them.
        .unwrap_or_else(|_| "warn,ktrlr=info,ktrlr_shell=info,gpui_shell=info,usvg=error,simplecss=error".into());
    let stderr = tracing_subscriber::fmt::layer().with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr())).with_writer(|| ktrlr_proto::log::OneLine(std::io::stderr()));
    let data_home = mods::daemon_paths().data_home;
    let (file, file_error) = match app_log::open(&data_home) {
        Ok(file) => {
            let (file, log): (&'static std::fs::File, &'static ktrlr_proto::log::Limited) = (Box::leak(Box::new(file)), Box::leak(Box::new(ktrlr_proto::log::Limited::new(app_log::path(&data_home)))));
            (Some(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(move || ktrlr_proto::log::OneLine(log.writer(file)))), None)
        }
        Err(e) => (None, Some(e)),
    };
    tracing_subscriber::registry().with(filter).with(stderr).with(file).init();
    if let Some(e) = file_error {
        tracing::warn!(error = %e, "app.log not opened; logging to stderr only");
    }
    log_panics();
}

fn log_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let at = info.location().map(ToString::to_string).unwrap_or_default();
        tracing::error!(thread = thread.name().unwrap_or("unnamed"), at, "panic: {}", ktrlr_proto::panic_message(info.payload()));
        default(info);
    }));
}
