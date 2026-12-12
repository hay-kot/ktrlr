//! The phone's Terminal over a real herdr-core: a fixture program prints colours and a menu, the test reads them back from
//! frames and answers with a key. It uses a scratch core session, never the default one, and stops it afterwards.

use core_client::types::RunSpec;
use core_client::{ConnectOptions, Core};
use ktrlr_mobile::terminal::{TermFrame, TermKey, TermKeyCode, TermRow, TermRun, Terminal, TerminalListener};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const SESSION: &str = "ktrlr-poke-test-rust";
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

fn hc_command() -> Command {
    let mut command = Command::new(pinned_hc());
    command.env("HC_SESSION", SESSION);
    command
}

struct StopScratchCore;

impl Drop for StopScratchCore {
    fn drop(&mut self) {
        let _ = hc_command().args(["server", "stop"]).output();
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
    let _stop = StopScratchCore;
    let core = Core::connect(hc_command(), ConnectOptions { hello_timeout: Some(Duration::from_secs(30)) }).expect("connect to the scratch core");
    let mut spec = RunSpec::new(vec!["bash".into(), "-c".into(), FIXTURE.into()]);
    spec.size = Some((60, 20));
    let address = core.run(&spec).expect("start the fixture terminal");

    let (dirty_tx, dirty) = mpsc::channel();
    let (closed_tx, closed) = mpsc::channel();
    let listener = Arc::new(Listener { dirty: Mutex::new(dirty_tx), closed: Mutex::new(closed_tx) });
    let terminal = Terminal::open(core.clone(), &address, 40, 15, listener).expect("attach");
    let mut phone = Phone { terminal, dirty, closed, screen: Screen::default() };

    phone.wait_for("the menu", |screen| screen.contains_row("2. Catalog first"));
    let frame = phone.screen.last.as_ref().unwrap();
    assert_eq!((frame.cols, frame.rows, frame.leads), (60, 20, false), "attaching keeps the grid the terminal has; the phone's 40x15 is not asked for");
    let orange = phone.screen.run_with("ORANGE").expect("the orange run");
    assert_eq!(orange.fg, 0xff8700, "256-colour 208");
    let blue = phone.screen.run_with("BLUE-BG").expect("the blue run");
    assert_eq!((blue.fg, blue.bg), (0xffffff, Some(0x005fff)));
    let styled = phone.screen.run_with("STYLED").expect("the styled run");
    assert!(styled.bold && styled.italic && styled.underline == 1);
    let frame = phone.screen.last.as_ref().unwrap();
    assert!(frame.scrollbar.total > frame.rows as u64, "the 300 history lines are kept as scrollback: {:?}", (frame.scrollbar.total, frame.rows));

    phone.terminal.scroll(10);
    phone.wait_for("scrolled history", |screen| screen.last.as_ref().is_some_and(|f| f.scrollbar.offset + f.scrollbar.len < f.scrollbar.total));
    phone.terminal.scroll_to_bottom();
    phone.wait_for("the bottom again", |screen| screen.contains_row("2. Catalog first"));

    phone.terminal.key(TermKey { key: TermKeyCode::Character { text: "2".into() }, ctrl: false, alt: false, shift: false });
    phone.wait_for("the echoed choice", |screen| screen.contains_row("picked: 2"));

    phone.terminal.resize(40, 15, 18, 36);
    phone.terminal.fit();
    phone.wait_for("the fit", |screen| screen.last.as_ref().is_some_and(|f| (f.cols, f.rows, f.leads) == (40, 15, true)));
    let size = core.call("terminal.get", serde_json::json!({"terminal": address})).expect("terminal.get");
    let size = size.get("terminal").unwrap_or(&size);
    assert_eq!((size["cols"].as_u64(), size["rows"].as_u64()), (Some(40), Some(15)), "fit resizes the terminal for every viewer");

    phone.terminal.close();
    core.kill(&address).expect("end the fixture terminal");
}
