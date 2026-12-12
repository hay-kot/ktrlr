//! The phone's Terminal over a real herdr-core: a fixture program prints colours and a menu, the test reads them back from
//! frames and answers with a key. It uses a scratch core session, never the default one, and stops it afterwards.

mod support;

use core_client::types::RunSpec;
use core_client::{ConnectOptions, Core};
use ktrlr_mobile::terminal::{TermCell, TermFrame, TermKey, TermKeyCode, TermPalette, TermRow, TermRun, Terminal, TerminalListener};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const SESSION: &str = "ktrlr-poke-test-rust";
const POLISH_SESSION: &str = "ktrlr-poke-t-polish";
const WHEEL_SESSION: &str = "ktrlr-poke-t-wheel";
const RESTORE_SESSION: &str = "ktrlr-poke-t-restore";
const PATIENCE: Duration = Duration::from_secs(90);

const FIXTURE: &str = r#"
for i in $(seq 1 300); do echo "history line $i"; done
printf '\033[48;5;27m\033[38;5;231m BLUE-BG \033[0m \033[38;5;208mORANGE\033[0m \033[1;3;4mSTYLED\033[0m\n'
printf '1. #88 first  2. Catalog first\n'
read -n1 choice
printf '\npicked: %s\n' "$choice"
sleep 120
"#;

fn pinned_hc() -> PathBuf {
    let hc = std::env::var_os("KTRLR_POKE_HC").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").expect("HOME is not set")).join(".local/share/ktrlr/bin/hc"));
    assert!(hc.exists(), "the pinned hc is missing at {}: run the ktrlr app once to unpack it, or set KTRLR_POKE_HC", hc.display());
    hc
}

fn hc_command(session: &str) -> Command {
    let mut command = Command::new(pinned_hc());
    command.env("HC_SESSION", session);
    command
}

struct StopScratchCore(&'static str);

impl Drop for StopScratchCore {
    fn drop(&mut self) {
        let _ = hc_command(self.0).args(["server", "stop"]).output();
    }
}

struct Listener {
    dirty: Mutex<mpsc::Sender<()>>,
    closed: Mutex<mpsc::Sender<String>>,
}

impl TerminalListener for Listener {
    fn on_dirty(&self) {
        let _ = self.dirty.lock().unwrap().send(());
    }

    fn on_closed(&self, reason: String) {
        let _ = self.closed.lock().unwrap().send(reason);
    }
}

/// The screen as frames paint it: each dirty row replaces the row before.
#[derive(Default)]
struct Screen {
    rows: BTreeMap<u16, Vec<TermRun>>,
    last: Option<TermFrame>,
}

impl Screen {
    fn apply(&mut self, mut frame: TermFrame) {
        for TermRow { index, runs } in std::mem::take(&mut frame.dirty) {
            self.rows.insert(index, runs);
        }
        self.last = Some(frame);
    }

    fn run_with(&self, needle: &str) -> Option<&TermRun> {
        self.rows.values().flatten().find(|run| run.text.contains(needle))
    }

    fn contains_row(&self, needle: &str) -> bool {
        self.rows.values().any(|runs| runs.iter().map(|run| run.text.as_str()).collect::<String>().contains(needle))
    }
}

struct Phone {
    terminal: Terminal,
    dirty: mpsc::Receiver<()>,
    closed: mpsc::Receiver<String>,
    screen: Screen,
}

impl Phone {
    /// Applies frames as the terminal announces them until `done` holds on the screen.
    fn wait_for(&mut self, what: &str, done: impl Fn(&Screen) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if done(&self.screen) {
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.dirty.recv_timeout(left) {
                Ok(()) => self.screen.apply(self.terminal.frame()),
                Err(_) => {
                    let closed = self.closed.try_recv().ok();
                    panic!(
                        "gave up waiting for {what}; closed: {closed:?}; screen: {:?}",
                        self.screen.rows.values().map(|runs| runs.iter().map(|r| r.text.as_str()).collect::<String>()).collect::<Vec<_>>()
                    );
                }
            }
        }
    }
}

#[test]
fn a_fixture_terminal_shows_colours_and_scrollback_and_takes_a_key() {
    let _stop = StopScratchCore(SESSION);
    let core = Core::connect(hc_command(SESSION), ConnectOptions { hello_timeout: Some(Duration::from_secs(30)) }).expect("connect to the scratch core");
    let mut spec = RunSpec::new(vec!["bash".into(), "-c".into(), FIXTURE.into()]);
    spec.size = Some((60, 20));
    let address = core.run(&spec).expect("start the fixture terminal");

    let (dirty_tx, dirty) = mpsc::channel();
    let (closed_tx, closed) = mpsc::channel();
    let listener = Arc::new(Listener { dirty: Mutex::new(dirty_tx), closed: Mutex::new(closed_tx) });
    let terminal = Terminal::open(core.clone(), &address, 40, 15, &support::hive_palette(), listener).expect("attach");
    let mut phone = Phone { terminal, dirty, closed, screen: Screen::default() };

    phone.wait_for("the menu", |screen| screen.contains_row("2. Catalog first"));
    let frame = phone.screen.last.as_ref().unwrap();
    assert_eq!((frame.cols, frame.rows), (40, 15), "the terminal takes the phone's size");
    let orange = phone.screen.run_with("ORANGE").expect("the orange run");
    assert_eq!(orange.fg, 0xff8700, "256-colour 208");
    let blue = phone.screen.run_with("BLUE-BG").expect("the blue run");
    assert_eq!((blue.fg, blue.bg), (0xffffff, Some(0x005fff)));
    let styled = phone.screen.run_with("STYLED").expect("the styled run");
    assert!(styled.bold && styled.italic && styled.underline == 1);
    let frame = phone.screen.last.as_ref().unwrap();
    assert!(frame.scrollbar.total > frame.rows as u64, "the 300 history lines are kept as scrollback: {:?}", (frame.scrollbar.total, frame.rows));

    phone.terminal.scroll(10, TermCell { col: 0, row: 0 });
    phone.wait_for("scrolled history", |screen| screen.last.as_ref().is_some_and(|f| f.scrollbar.offset + f.scrollbar.len < f.scrollbar.total));
    phone.terminal.scroll_to_bottom();
    phone.wait_for("the bottom again", |screen| screen.contains_row("2. Catalog first"));

    phone.terminal.key(TermKey { key: TermKeyCode::Character { text: "2".into() }, ctrl: false, alt: false, shift: false });
    phone.wait_for("the echoed choice", |screen| screen.contains_row("picked: 2"));

    let light = TermPalette { fg: 0x111214, bg: 0xfdfdfd, ..support::hive_palette() };
    phone.terminal.set_palette(light);
    phone.wait_for("the light theme", |screen| screen.last.as_ref().is_some_and(|f| f.theme_bg == 0xfdfdfd));
    phone.wait_for("the text redrawn in the new foreground", |screen| screen.run_with("picked: 2").is_some_and(|run| run.fg == 0x111214));

    phone.terminal.close();
    core.kill(&address).expect("end the fixture terminal");
}

/// Prints what the program reads after it asks for the alternate screen (and mouse reports when MOUSE is set).
const WHEEL_FIXTURE: &str = r#"
for i in $(seq 1 100); do echo "history line $i"; done
printf '\033[?1049h'
if [ -n "$MOUSE" ]; then printf '\033[?1000h\033[?1006h'; fi
printf 'WHEEL-READY\n'
IFS= read -rsn "$COUNT" input
printf 'GOT:%s\n' "$(printf %s "$input" | od -An -c | tr -d ' \n' | sed 's/033//g;s/<//g;s/;/,/g')"
sleep 120
"#;

fn open_wheel_terminal(core: &Arc<Core>, session: &str, mouse: bool) -> (Phone, String) {
    let mut spec = RunSpec::new(vec!["bash".into(), "-c".into(), WHEEL_FIXTURE.into()]);
    spec.size = Some((60, 20));
    spec.env.insert("COUNT".into(), if mouse { "20" } else { "9" }.into());
    if mouse {
        spec.env.insert("MOUSE".into(), "1".into());
    }
    let address = core.run(&spec).unwrap_or_else(|e| panic!("start the wheel fixture in {session}: {e}"));
    let (dirty_tx, dirty) = mpsc::channel();
    let (closed_tx, closed) = mpsc::channel();
    let listener = Arc::new(Listener { dirty: Mutex::new(dirty_tx), closed: Mutex::new(closed_tx) });
    let terminal = Terminal::open(core.clone(), &address, 40, 15, &support::hive_palette(), listener).expect("attach");
    let mut phone = Phone { terminal, dirty, closed, screen: Screen::default() };
    phone.wait_for("the program on the alternate screen", |screen| screen.contains_row("WHEEL-READY"));
    (phone, address)
}

/// A program on the alternate screen has no scrollback to drag through, so the wheel reaches it as arrow keys, or as wheel
/// reports once it tracks the mouse, as on the desktop.
#[test]
fn the_wheel_reaches_a_program_on_the_alternate_screen_as_arrows_or_mouse_reports() {
    let _stop = StopScratchCore(WHEEL_SESSION);
    let core = Core::connect(hc_command(WHEEL_SESSION), ConnectOptions { hello_timeout: Some(Duration::from_secs(30)) }).expect("connect to the scratch core");

    let (mut arrows, address) = open_wheel_terminal(&core, WHEEL_SESSION, false);
    assert!(arrows.screen.last.as_ref().unwrap().app_scrolls);
    arrows.terminal.scroll(2, TermCell { col: 3, row: 3 });
    arrows.terminal.scroll(-1, TermCell { col: 3, row: 3 });
    arrows.wait_for("two ups and a down as arrow keys", |screen| screen.contains_row("GOT:[A[A[B"));
    arrows.terminal.close();
    core.kill(&address).expect("end the arrow fixture");

    let (mut mouse, address) = open_wheel_terminal(&core, WHEEL_SESSION, true);
    mouse.terminal.scroll(1, TermCell { col: 3, row: 2 });
    mouse.terminal.scroll(-1, TermCell { col: 3, row: 2 });
    mouse.wait_for("a wheel up and a wheel down report at the cell", |screen| screen.contains_row("GOT:[64,4,3M[65,4,3M"));
    mouse.terminal.close();
    core.kill(&address).expect("end the mouse fixture");
}

const POLISH_FIXTURE: &str = r#"
for i in $(seq 1 200); do echo "history line $i"; done
printf 'alpha bravo charlie\n'
printf 'wide \xe6\x97\xa5\xe6\x9c\xac end\n'
printf 'READY\n'
until [ -e "$GO_FILE" ]; do sleep 0.1; done
for i in $(seq 1 40); do echo "late line $i"; done
printf 'LATE-DONE\n'
sleep 120
"#;

impl Screen {
    fn row_of(&self, needle: &str) -> Option<u16> {
        self.rows.iter().find(|(_, runs)| runs.iter().map(|run| run.text.as_str()).collect::<String>().contains(needle)).map(|(index, _)| *index)
    }
}

/// Selection, scrolling that new output does not disturb, and a resize to a new grid, on a real terminal.
#[test]
fn selection_copies_text_scrollback_stays_put_and_a_resize_changes_the_grid() {
    let _stop = StopScratchCore(POLISH_SESSION);
    let core = Core::connect(hc_command(POLISH_SESSION), ConnectOptions { hello_timeout: Some(Duration::from_secs(30)) }).expect("connect to the scratch core");
    let go_file = std::env::temp_dir().join(format!("ktrlr-poke-polish-go-{}", std::process::id()));
    let _ = std::fs::remove_file(&go_file);
    let mut spec = RunSpec::new(vec!["bash".into(), "-c".into(), POLISH_FIXTURE.into()]);
    spec.size = Some((60, 20));
    spec.env.insert("GO_FILE".into(), go_file.display().to_string());
    let address = core.run(&spec).expect("start the fixture terminal");
    let (dirty_tx, dirty) = mpsc::channel();
    let (closed_tx, closed) = mpsc::channel();
    let listener = Arc::new(Listener { dirty: Mutex::new(dirty_tx), closed: Mutex::new(closed_tx) });
    let terminal = Terminal::open(core.clone(), &address, 40, 15, &support::hive_palette(), listener).expect("attach");
    let mut phone = Phone { terminal, dirty, closed, screen: Screen::default() };

    phone.wait_for("the fixture", |screen| screen.contains_row("READY"));
    let row = phone.screen.row_of("alpha bravo").expect("the words row");
    assert_eq!(phone.terminal.selection_text(), None, "nothing is selected yet");
    phone.terminal.select_word(TermCell { col: 8, row });
    phone.wait_for("the word selection", |screen| screen.last.as_ref().is_some_and(|f| f.selection.is_some()));
    assert_eq!(phone.terminal.selection_text().as_deref(), Some("bravo"));
    let selection = phone.screen.last.as_ref().unwrap().selection.as_ref().unwrap();
    assert_eq!((selection.start_col, selection.start_row, selection.end_col, selection.end_row), (6, row as i64, 10, row as i64));
    assert!(phone.screen.rows[&row].iter().any(|run| run.bg == Some(0x614b26) && run.text == "bravo"), "the selected cells carry the selection colour");

    phone.terminal.select(TermCell { col: 18, row }, TermCell { col: 0, row });
    phone.wait_for("the dragged selection", |screen| screen.last.as_ref().is_some_and(|f| f.selection.as_ref().is_some_and(|s| s.end_col == 18)));
    assert_eq!(phone.terminal.selection_text().as_deref(), Some("alpha bravo charlie"), "a backwards drag selects the same text");

    let wide_row = phone.screen.row_of("wide").expect("the wide row");
    phone.terminal.select(TermCell { col: 0, row: wide_row }, TermCell { col: 12, row: wide_row });
    phone.wait_for("the wide selection", |screen| screen.last.as_ref().is_some_and(|f| f.selection.as_ref().is_some_and(|s| s.start_row == wide_row as i64 && s.end_col == 12)));
    assert_eq!(phone.terminal.selection_text().as_deref(), Some("wide 日本 end"));
    assert!(phone.screen.rows[&wide_row].iter().any(|run| run.text == "日" && run.cols == 2), "a wide character is a run of two cells");

    phone.terminal.clear_selection();
    phone.wait_for("the cleared selection", |screen| screen.last.as_ref().is_some_and(|f| f.selection.is_none()));
    assert_eq!(phone.terminal.selection_text(), None);

    phone.terminal.scroll(30, TermCell { col: 0, row: 0 });
    phone.wait_for("scrolled history", |screen| screen.last.as_ref().is_some_and(|f| f.scrollbar.offset + f.scrollbar.len < f.scrollbar.total));
    let before = phone.screen.last.as_ref().unwrap().scrollbar.offset;
    let total = phone.screen.last.as_ref().unwrap().scrollbar.total;
    std::fs::write(&go_file, b"").unwrap();
    phone.wait_for("late output behind the scrolled view", |screen| screen.last.as_ref().is_some_and(|f| f.scrollbar.total > total));
    let after = phone.screen.last.as_ref().unwrap().scrollbar.offset;
    assert_eq!(after, before, "new output does not move a view that is scrolled up");
    assert!(!phone.screen.contains_row("LATE-DONE"));
    phone.terminal.scroll_to_bottom();
    phone.wait_for("the bottom", |screen| screen.contains_row("LATE-DONE"));

    phone.terminal.resize(30, 10, 11, 22);
    phone.wait_for("the new grid", |screen| screen.last.as_ref().is_some_and(|f| (f.cols, f.rows) == (30, 10)));
    wait_for_size(&core, &address, (30, 10), "the font change's grid");

    phone.terminal.close();
    core.kill(&address).expect("end the fixture terminal");
    let _ = std::fs::remove_file(&go_file);
}

fn terminal_size(core: &Core, address: &str) -> (u64, u64) {
    let reply = core.call("terminal.get", serde_json::json!({"terminal": address})).expect("terminal.get");
    let terminal = reply.get("terminal").unwrap_or(&reply);
    (terminal["cols"].as_u64().unwrap(), terminal["rows"].as_u64().unwrap())
}

/// Asks the core until the terminal has this size; each answer is a round trip, so this is a wait on the core, not on time.
fn wait_for_size(core: &Core, address: &str, wanted: (u64, u64), what: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let size = terminal_size(core, address);
        if size == wanted {
            return;
        }
        assert!(Instant::now() < deadline, "gave up waiting for {what}: the terminal is {size:?}, wanted {wanted:?}");
        std::thread::yield_now();
    }
}

/// The poke bridge example, which cargo builds for this test.
fn bridge_binary() -> PathBuf {
    let bridge = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/debug/examples/poke_bridge");
    assert!(bridge.exists(), "the poke_bridge example is not built at {}", bridge.display());
    bridge
}

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port()
}

struct Bridge {
    child: std::process::Child,
    core_port: u16,
}

impl Bridge {
    fn start(session: &str) -> Bridge {
        let (daemon_port, core_port) = (free_port(), free_port());
        let mut child = Command::new(bridge_binary())
            .args(["--daemon-port", &daemon_port.to_string(), "--core-port", &core_port.to_string()])
            .env("KTRLR_POKE_HC", pinned_hc())
            .env("KTRLR_POKE_HC_SESSION", session)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("start the bridge");
        let mut first = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.as_mut().unwrap()), &mut first).unwrap();
        assert!(first.contains("poke bridge"), "the bridge did not start: {first:?}");
        Bridge { child, core_port }
    }

    fn connect(&self) -> (Arc<Core>, std::net::TcpStream) {
        let stream = std::net::TcpStream::connect(("127.0.0.1", self.core_port)).expect("connect to the bridge");
        let core = Core::connect_stream(stream.try_clone().unwrap(), stream.try_clone().unwrap(), ConnectOptions { hello_timeout: Some(Duration::from_secs(30)) }).expect("hello through the bridge");
        (core, stream)
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn open_phone(core: Arc<Core>, address: &str) -> Terminal {
    let (dirty, _) = mpsc::channel();
    let (closed, _) = mpsc::channel();
    Terminal::open(core, address, 50, 30, &support::hive_palette(), Arc::new(Listener { dirty: Mutex::new(dirty), closed: Mutex::new(closed) })).expect("attach through the bridge")
}

/// A second viewer plays the desktop: it attaches at 120x40, and the terminal must be that size again after the phone leaves.
#[test]
fn the_desktop_gets_its_size_back_when_the_phone_leaves() {
    let _stop = StopScratchCore(RESTORE_SESSION);
    let desktop = Core::connect(hc_command(RESTORE_SESSION), ConnectOptions { hello_timeout: Some(Duration::from_secs(30)) }).expect("connect to the scratch core");
    let address = desktop.run(&RunSpec::new(vec!["bash".into(), "-c".into(), "sleep 600".into()])).expect("start the fixture terminal");
    let _desktop_view = desktop.attach(&address, 120, 40, serde_json::json!({}), false).expect("the desktop attaches");
    wait_for_size(&desktop, &address, (120, 40), "the desktop's size");
    let bridge = Bridge::start(RESTORE_SESSION);

    let (phone_core, _link) = bridge.connect();
    let phone = open_phone(phone_core, &address);
    wait_for_size(&desktop, &address, (50, 30), "the phone's size");
    phone.close();
    wait_for_size(&desktop, &address, (120, 40), "the size after a clean close");

    let (phone_core, link) = bridge.connect();
    let _phone = open_phone(phone_core, &address);
    wait_for_size(&desktop, &address, (50, 30), "the phone's size again");
    link.shutdown(std::net::Shutdown::Both).unwrap();
    wait_for_size(&desktop, &address, (120, 40), "the size after the link dropped");

    let mut app = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "phone_process", "--nocapture"])
        .env("POKE_CORE_PORT", bridge.core_port.to_string())
        .env("POKE_ADDRESS", &address)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("start the phone process");
    let mut lines = std::io::BufRead::lines(std::io::BufReader::new(app.stdout.take().unwrap()));
    assert!(lines.any(|line| line.is_ok_and(|line| line == "PHONE READY")), "the phone process never attached");
    wait_for_size(&desktop, &address, (50, 30), "the phone process's size");
    app.kill().unwrap();
    app.wait().unwrap();
    wait_for_size(&desktop, &address, (120, 40), "the size after the phone process was killed");

    desktop.kill(&address).expect("end the fixture terminal");
}

/// The phone side of the kill check: attaches through the bridge, says so, and stays until it is killed.
#[test]
#[ignore = "run by the_desktop_gets_its_size_back_when_the_phone_leaves"]
fn phone_process() {
    let stream = std::net::TcpStream::connect(("127.0.0.1", std::env::var("POKE_CORE_PORT").unwrap().parse::<u16>().unwrap())).unwrap();
    let core = Core::connect_stream(stream.try_clone().unwrap(), stream, ConnectOptions::default()).unwrap();
    let _phone = open_phone(core, &std::env::var("POKE_ADDRESS").unwrap());
    println!("PHONE READY");
    loop {
        std::thread::park();
    }
}
