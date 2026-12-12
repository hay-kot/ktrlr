//! One live terminal for the phone: an actor thread owns the libghostty-vt screen (it is not Send) and the core attach.
//! Swift calls the object from any thread; each call is a message to the actor, and `frame` waits for its reply.

use core_client::{Core, Stream};
use ghostty_sys::*;
use ktrlr_vt::{Cell, Cursor, CursorShape, Rgb, Theme, Underline, Vt};
use serde_json::{Value, json};
use std::rc::Rc;
use std::sync::{Arc, mpsc};

const DEFAULT_CELL: (u32, u32) = (9, 18);

#[uniffi::export(with_foreign)]
pub trait TerminalListener: Send + Sync {
    /// A frame is ready; Swift calls `frame()` on its next display tick. Not called again until `frame()` ran.
    fn on_dirty(&self);
    /// The stream ended: the program exited, the core dropped the viewer or the connection was lost.
    fn on_closed(&self, reason: String);
}

#[derive(uniffi::Enum)]
pub enum TermKeyCode {
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Function {
        n: u8,
    },
    /// One typed character as the keyboard names it: `c`, `2`, `:`.
    Character {
        text: String,
    },
}

#[derive(uniffi::Record)]
pub struct TermKey {
    pub key: TermKeyCode,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// A row of cells with equal style, drawn from its column. Colours are 0xRRGGBB with reverse video, faint text and
/// selection already applied; `bg` is None for the terminal's own background.
#[derive(uniffi::Record)]
pub struct TermRun {
    pub text: String,
    pub cols: u16,
    pub fg: u32,
    pub bg: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    /// 0 none, 1 single, 2 double, 3 curly, 4 dotted, 5 dashed.
    pub underline: u8,
    pub strike: bool,
}

#[derive(uniffi::Record)]
pub struct TermRow {
    pub index: u16,
    pub runs: Vec<TermRun>,
}

#[derive(uniffi::Enum)]
pub enum TermCursorShape {
    Block,
    Bar,
    Underline,
    Hollow,
}

#[derive(uniffi::Record)]
pub struct TermCursor {
    pub visible: bool,
    pub col: u16,
    pub row: u16,
    pub shape: TermCursorShape,
    pub color: u32,
}

/// Rows above and below the viewport, as libghostty-vt counts them.
#[derive(uniffi::Record)]
pub struct TermScrollbar {
    pub total: u64,
    pub offset: u64,
    pub len: u64,
}

#[derive(uniffi::Record)]
pub struct TermFrame {
    pub cols: u16,
    pub rows: u16,
    /// Rows that changed since the last frame; every row after a resize, a scroll or a theme change.
    pub dirty: Vec<TermRow>,
    pub cursor: TermCursor,
    pub scrollbar: TermScrollbar,
    pub theme_bg: u32,
    /// True when this viewer's size is the terminal's: after `fit`, or when the core says the phone leads. Otherwise the grid is another viewer's.
    pub leads: bool,
    /// Set when the program changed it since the last frame.
    pub title: Option<String>,
}

enum Event {
    Frame(mpsc::Sender<TermFrame>),
    Resize { cols: u16, rows: u16, cell: (u32, u32) },
    Fit,
    Key(TermKey),
    Text(String),
    Paste(String),
    Scroll(i32),
    ScrollToBottom,
    Stream(Stream),
    Close,
}

#[derive(uniffi::Object)]
pub struct Terminal {
    events: mpsc::Sender<Event>,
}

impl Terminal {
    /// Attaches to `address` and starts the actor. Blocks until the core answers the attach.
    pub fn open(core: Arc<Core>, address: &str, cols: u16, rows: u16, listener: Arc<dyn TerminalListener>) -> Result<Terminal, String> {
        let (events, inbox) = mpsc::channel();
        let (ready_tx, ready) = mpsc::channel();
        let address = address.to_owned();
        let sender = events.clone();
        std::thread::Builder::new()
            .name("terminal".into())
            .spawn(move || match Actor::attach(core, &address, cols, rows, listener, &sender) {
                Ok(mut actor) => {
                    let _ = ready_tx.send(Ok(()));
                    actor.run(inbox);
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                }
            })
            .map_err(|e| e.to_string())?;
        ready.recv().map_err(|_| "the terminal thread ended".to_owned())??;
        Ok(Terminal { events })
    }
}

#[uniffi::export]
impl Terminal {
    pub fn frame(&self) -> TermFrame {
        let (reply, frame) = mpsc::channel();
        let _ = self.events.send(Event::Frame(reply));
        frame.recv().unwrap_or_else(|_| TermFrame::closed())
    }

    /// Tells the core how many cells fit the phone and how big a cell is in pixels. It never resizes the terminal: the phone
    /// follows the grid the core reports until `fit`.
    pub fn resize(&self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) {
        let _ = self.events.send(Event::Resize { cols, rows, cell: (cell_w.max(1), cell_h.max(1)) });
    }

    /// Takes the terminal's size for the phone's grid, for every viewer. Without it the phone shows the grid another viewer set.
    pub fn fit(&self) {
        let _ = self.events.send(Event::Fit);
    }

    /// Encodes with libghostty-vt's key encoder, so the program's keyboard modes (kitty flags) apply.
    pub fn key(&self, key: TermKey) {
        let _ = self.events.send(Event::Key(key));
    }

    /// Typed text, sent as it is (newlines become returns). Keys with modifiers go through `key`.
    pub fn text(&self, text: String) {
        let _ = self.events.send(Event::Text(text));
    }

    pub fn paste(&self, text: String) {
        let _ = self.events.send(Event::Paste(text));
    }

    /// Positive rows show older output.
    pub fn scroll(&self, rows: i32) {
        let _ = self.events.send(Event::Scroll(rows));
    }

    pub fn scroll_to_bottom(&self) {
        let _ = self.events.send(Event::ScrollToBottom);
    }

    pub fn close(&self) {
        let _ = self.events.send(Event::Close);
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.events.send(Event::Close);
    }
}

impl TermFrame {
    fn closed() -> TermFrame {
        TermFrame {
            cols: 0,
            rows: 0,
            dirty: Vec::new(),
            cursor: TermCursor { visible: false, col: 0, row: 0, shape: TermCursorShape::Block, color: 0 },
            scrollbar: TermScrollbar { total: 0, offset: 0, len: 0 },
            theme_bg: 0,
            leads: false,
            title: None,
        }
    }
}

struct Actor {
    vt: Vt,
    core: Arc<Core>,
    channel: u32,
    size_control: bool,
    cell: (u32, u32),
    fitted: (u16, u16),
    shown: Vec<Rc<Vec<Cell>>>,
    show_all: bool,
    listener: Arc<dyn TerminalListener>,
    theme: Theme,
    notified: bool,
    address: String,
    events: mpsc::Sender<Event>,
    leads: bool,
}

impl Actor {
    /// Attaches without taking the lead: the grid stays what the terminal's viewers have until `fit`. A core without
    /// size control resizes the terminal to whatever an attach asks, so then the attach asks for the size it already has.
    fn attach(core: Arc<Core>, address: &str, cols: u16, rows: u16, listener: Arc<dyn TerminalListener>, events: &mpsc::Sender<Event>) -> Result<Actor, String> {
        let theme = hive_dark();
        let (grid_cols, grid_rows) = if core.supports_size_control() { (cols, rows) } else { current_size(&core, address).unwrap_or((cols, rows)) };
        let attached = core.attach(address, grid_cols, grid_rows, display_facts(&theme, DEFAULT_CELL), true).map_err(|e| format!("{e:#}"))?;
        let (channel, size_control) = forward(attached, events).map_err(|e| e.to_string())?;
        let mut vt = Vt::new(grid_cols, grid_rows, theme.clone());
        vt.resize(grid_cols, grid_rows, DEFAULT_CELL.0, DEFAULT_CELL.1);
        vt.set_core_size_reports(size_control);
        Ok(Actor {
            vt,
            core,
            channel,
            size_control,
            cell: DEFAULT_CELL,
            fitted: (cols, rows),
            shown: Vec::new(),
            show_all: true,
            listener,
            theme,
            notified: false,
            address: address.to_owned(),
            events: events.clone(),
            leads: false,
        })
    }

    /// The core took the size control away (another viewer claimed it); attach again as the desktop does.
    fn reattach(&mut self) {
        let attached = self.core.attach(&self.address, self.vt.cols, self.vt.rows, display_facts(&self.theme, self.cell), true);
        match attached.map_err(|e| e.to_string()).and_then(|attached| forward(attached, &self.events).map_err(|e| e.to_string())) {
            Ok((channel, size_control)) => {
                self.channel = channel;
                self.size_control = size_control;
                self.leads = false;
                self.show_all = true;
                self.changed();
            }
            Err(_) => self.listener.on_closed("lost".to_owned()),
        }
    }

    fn run(&mut self, inbox: mpsc::Receiver<Event>) {
        while let Ok(event) = inbox.recv() {
            match event {
                Event::Close => break,
                Event::Frame(reply) => {
                    let _ = reply.send(self.frame());
                }
                Event::Resize { cols, rows, cell } => self.resize(cols, rows, cell),
                Event::Fit => self.fit(),
                Event::Key(key) => {
                    let bytes = encode_key(&mut self.vt, &key);
                    self.type_bytes(&bytes);
                }
                Event::Text(text) => self.type_bytes(text.replace("\r\n", "\r").replace('\n', "\r").as_bytes()),
                Event::Paste(text) => {
                    let bytes = self.vt.paste_bytes(&text);
                    self.type_bytes(&bytes);
                }
                Event::Scroll(rows) => {
                    self.vt.scroll_viewport(-(rows as isize));
                    self.changed();
                }
                Event::ScrollToBottom => {
                    self.vt.scroll_to_bottom();
                    self.changed();
                }
                Event::Stream(item) => self.stream(item),
            }
        }
        self.core.detach(self.channel);
    }

    fn stream(&mut self, item: Stream) {
        match item {
            Stream::Data(bytes) => {
                self.vt.write(&bytes);
                // The core waits for credit before it sends more.
                self.core.credit(self.channel, bytes.len());
                let replies = self.vt.take_replies();
                self.core.automatic_input(self.channel, &replies);
                self.changed();
            }
            Stream::SizeControl { cols, rows, leads } if self.size_control && cols > 0 && rows > 0 => {
                self.leads = leads;
                self.vt.resize(cols, rows, self.cell.0, self.cell.1);
                self.show_all = true;
                self.changed();
            }
            Stream::SizeControl { .. } => {}
            Stream::Closed(why) if why["reason"] == "size_control_lost" => self.reattach(),
            Stream::Closed(why) => self.listener.on_closed(why["reason"].as_str().unwrap_or("ended").to_owned()),
            Stream::Lost => self.listener.on_closed("lost".to_owned()),
        }
    }

    fn resize(&mut self, cols: u16, rows: u16, cell: (u32, u32)) {
        self.fitted = (cols, rows);
        if std::mem::replace(&mut self.cell, cell) != cell {
            self.vt.resize(self.vt.cols, self.vt.rows, cell.0, cell.1);
            self.core.facts(self.channel, &display_facts(&self.theme, cell));
        }
    }

    fn fit(&mut self) {
        let (cols, rows) = self.fitted;
        if self.size_control {
            // The core answers with SizeControl, and this viewer leads from then on.
            self.core.facts(self.channel, &json!({"size": {"cols": cols, "rows": rows}}));
            return;
        }
        self.vt.resize(cols, rows, self.cell.0, self.cell.1);
        self.core.resize(self.channel, cols, rows);
        let replies = self.vt.take_replies();
        self.core.automatic_input(self.channel, &replies);
        self.leads = true;
        self.show_all = true;
        self.changed();
    }

    fn type_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let scrollbar = self.vt.scrollbar();
        if scrollbar.offset + scrollbar.len < scrollbar.total {
            self.vt.scroll_to_bottom();
            self.changed();
        }
        self.core.input(self.channel, bytes);
    }

    fn changed(&mut self) {
        if !std::mem::replace(&mut self.notified, true) {
            self.listener.on_dirty();
        }
    }

    fn frame(&mut self) -> TermFrame {
        self.notified = false;
        let frame = self.vt.frame();
        let all = frame.all || self.show_all || self.shown.len() != frame.rows.len();
        self.show_all = false;
        let default_bg = self.theme.bg;
        let dirty = frame.rows.iter().enumerate().filter(|(i, row)| all || !Rc::ptr_eq(row, &self.shown[*i])).map(|(i, row)| TermRow { index: i as u16, runs: runs(row, default_bg) }).collect();
        self.shown = frame.rows;
        let scrollbar = self.vt.scrollbar();
        TermFrame {
            cols: self.vt.cols,
            rows: self.vt.rows,
            dirty,
            cursor: cursor(frame.cursor),
            scrollbar: TermScrollbar { total: scrollbar.total, offset: scrollbar.offset, len: scrollbar.len },
            theme_bg: pack(frame.bg),
            leads: self.leads,
            title: self.vt.take_title(),
        }
    }
}

/// Moves the attach's frames into the actor's inbox from a thread of their own. Returns the channel and whether the core gave size control.
fn forward(attached: core_client::Attached, events: &mpsc::Sender<Event>) -> std::io::Result<(u32, bool)> {
    let events = events.clone();
    let core_client::Attached { channel, size_control, stream, .. } = attached;
    std::thread::Builder::new().name("terminal-stream".into()).spawn(move || {
        while let Ok(item) = stream.recv_blocking() {
            if events.send(Event::Stream(item)).is_err() {
                break;
            }
        }
    })?;
    Ok((channel, size_control))
}

/// The terminal's grid as the core has it now.
fn current_size(core: &Core, address: &str) -> Option<(u16, u16)> {
    let reply = core.call("terminal.get", json!({"terminal": address})).ok()?;
    let terminal = reply.get("terminal").unwrap_or(&reply);
    Some((u16::try_from(terminal["cols"].as_u64()?).ok()?, u16::try_from(terminal["rows"].as_u64()?).ok()?))
}

fn cursor(cursor: Option<Cursor>) -> TermCursor {
    match cursor {
        Some(c) => TermCursor {
            visible: true,
            col: c.x,
            row: c.y,
            shape: match c.shape {
                CursorShape::Block => TermCursorShape::Block,
                CursorShape::Bar => TermCursorShape::Bar,
                CursorShape::Underline => TermCursorShape::Underline,
                CursorShape::Hollow => TermCursorShape::Hollow,
            },
            color: pack(c.color),
        },
        None => TermCursor { visible: false, col: 0, row: 0, shape: TermCursorShape::Block, color: 0 },
    }
}

fn pack(c: Rgb) -> u32 {
    (c.0 as u32) << 16 | (c.1 as u32) << 8 | c.2 as u32
}

fn rgb(hex: u32) -> Rgb {
    Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// The hive preset of `src/settings.rs`, copied until the generated theme tables exist.
fn hive_dark() -> Theme {
    let ansi = [0x1f2329, 0xef6b6b, 0x4ec27a, 0xe5a33a, 0x5b8def, 0xb48ef0, 0x5fc0d6, 0xc9ccd1, 0x4a4e55, 0xff8585, 0x6fd896, 0xf2bb5c, 0x7aa5f5, 0xc9a6ff, 0x7fd4e6, 0xf2f3f5];
    Theme { fg: rgb(0xc9ccd1), bg: rgb(0x111318), cursor: rgb(0xe5a33a), selection_bg: rgb(0x614b26), palette16: ansi.map(rgb), minimum_contrast: 1.0 }
}

fn display_facts(theme: &Theme, cell: (u32, u32)) -> Value {
    let hex = |c: Rgb| format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2);
    json!({"fg": hex(theme.fg), "bg": hex(theme.bg), "cursor": hex(theme.cursor), "cell": [cell.0, cell.1]})
}

fn blend(from: Rgb, to: Rgb) -> Rgb {
    let mid = |a: u8, b: u8| ((a as u16 + b as u16) / 2) as u8;
    Rgb(mid(from.0, to.0), mid(from.1, to.1), mid(from.2, to.2))
}

fn underline_code(underline: Option<Underline>) -> u8 {
    match underline {
        None => 0,
        Some(Underline::Single) => 1,
        Some(Underline::Double) => 2,
        Some(Underline::Curly) => 3,
        Some(Underline::Dotted) => 4,
        Some(Underline::Dashed) => 5,
    }
}

fn runs(cells: &[Cell], default_bg: Rgb) -> Vec<TermRun> {
    let mut runs: Vec<TermRun> = Vec::new();
    let mut skip_tail = false;
    for cell in cells {
        if std::mem::take(&mut skip_tail) {
            continue;
        }
        skip_tail = cell.wide;
        let fg = if cell.faint { blend(cell.fg, cell.painted_bg().unwrap_or(default_bg)) } else { cell.fg };
        let (fg, bg) = (pack(fg), cell.painted_bg().map(pack));
        let underline = underline_code(cell.underline);
        let text = if cell.text.is_empty() { " " } else { cell.text.as_str() };
        let cols = if cell.wide { 2 } else { 1 };
        match runs.last_mut() {
            Some(run) if run.fg == fg && run.bg == bg && run.bold == cell.bold && run.italic == cell.italic && run.underline == underline && run.strike == cell.strike => {
                run.text.push_str(text);
                run.cols += cols;
            }
            _ => runs.push(TermRun { text: text.to_owned(), cols, fg, bg, bold: cell.bold, italic: cell.italic, underline, strike: cell.strike }),
        }
    }
    while runs.last().is_some_and(|run| run.bg.is_none() && run.underline == 0 && !run.strike && run.text.trim().is_empty()) {
        runs.pop();
    }
    runs
}

const SHIFTED_KEYS: &[(char, char)] = &[
    ('~', '`'),
    ('!', '1'),
    ('@', '2'),
    ('#', '3'),
    ('$', '4'),
    ('%', '5'),
    ('^', '6'),
    ('&', '7'),
    ('*', '8'),
    ('(', '9'),
    (')', '0'),
    ('_', '-'),
    ('+', '='),
    ('{', '['),
    ('}', ']'),
    ('|', '\\'),
    (':', ';'),
    ('"', '\''),
    ('<', ','),
    ('>', '.'),
    ('?', '/'),
];

/// The key a character sits on, whether it needs shift, and the character without shift.
fn character_key(c: char) -> Option<(GhosttyKey, bool, char)> {
    let (base, shifted) = match SHIFTED_KEYS.iter().find(|(s, _)| *s == c) {
        Some((_, base)) => (*base, true),
        None if c.is_ascii_uppercase() => (c.to_ascii_lowercase(), true),
        None => (c, false),
    };
    let code = match base {
        'a'..='z' => GHOSTTY_KEY_A + (base as u8 - b'a') as GhosttyKey,
        '0'..='9' => GHOSTTY_KEY_DIGIT_0 + (base as u8 - b'0') as GhosttyKey,
        ' ' => GHOSTTY_KEY_SPACE,
        '`' => GHOSTTY_KEY_BACKQUOTE,
        '\\' => GHOSTTY_KEY_BACKSLASH,
        '[' => GHOSTTY_KEY_BRACKET_LEFT,
        ']' => GHOSTTY_KEY_BRACKET_RIGHT,
        ',' => GHOSTTY_KEY_COMMA,
        '=' => GHOSTTY_KEY_EQUAL,
        '-' => GHOSTTY_KEY_MINUS,
        '.' => GHOSTTY_KEY_PERIOD,
        '\'' => GHOSTTY_KEY_QUOTE,
        ';' => GHOSTTY_KEY_SEMICOLON,
        '/' => GHOSTTY_KEY_SLASH,
        _ => return None,
    };
    Some((code, shifted, base))
}

fn encode_key(vt: &mut Vt, key: &TermKey) -> Vec<u8> {
    let mut mods = 0 as GhosttyMods;
    for (on, flag) in [(key.ctrl, GHOSTTY_MODS_CTRL), (key.alt, GHOSTTY_MODS_ALT), (key.shift, GHOSTTY_MODS_SHIFT)] {
        if on {
            mods |= flag as GhosttyMods;
        }
    }
    let (code, mods, consumed, text, unshifted) = match &key.key {
        TermKeyCode::Enter => (GHOSTTY_KEY_ENTER, mods, 0, None, None),
        TermKeyCode::Tab => (GHOSTTY_KEY_TAB, mods, 0, None, None),
        TermKeyCode::Escape => (GHOSTTY_KEY_ESCAPE, mods, 0, None, None),
        TermKeyCode::Backspace => (GHOSTTY_KEY_BACKSPACE, mods, 0, None, None),
        TermKeyCode::Delete => (GHOSTTY_KEY_DELETE, mods, 0, None, None),
        TermKeyCode::Insert => (GHOSTTY_KEY_INSERT, mods, 0, None, None),
        TermKeyCode::Home => (GHOSTTY_KEY_HOME, mods, 0, None, None),
        TermKeyCode::End => (GHOSTTY_KEY_END, mods, 0, None, None),
        TermKeyCode::PageUp => (GHOSTTY_KEY_PAGE_UP, mods, 0, None, None),
        TermKeyCode::PageDown => (GHOSTTY_KEY_PAGE_DOWN, mods, 0, None, None),
        TermKeyCode::Up => (GHOSTTY_KEY_ARROW_UP, mods, 0, None, None),
        TermKeyCode::Down => (GHOSTTY_KEY_ARROW_DOWN, mods, 0, None, None),
        TermKeyCode::Left => (GHOSTTY_KEY_ARROW_LEFT, mods, 0, None, None),
        TermKeyCode::Right => (GHOSTTY_KEY_ARROW_RIGHT, mods, 0, None, None),
        TermKeyCode::Function { n } if (1..=12).contains(n) => (GHOSTTY_KEY_F1 + (n - 1) as GhosttyKey, mods, 0, None, None),
        TermKeyCode::Function { .. } => return Vec::new(),
        TermKeyCode::Character { text } => {
            let Some(c) = text.chars().next() else { return Vec::new() };
            let Some((code, shifted, base)) = character_key(c) else { return text.as_bytes().to_vec() };
            let consumed = if shifted { GHOSTTY_MODS_SHIFT as GhosttyMods } else { 0 };
            (code, mods | consumed, consumed, (!key.ctrl).then_some(text.as_str()), Some(base))
        }
    };
    vt.encode_key(code, mods, consumed, text, unshifted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vt() -> Vt {
        Vt::new(20, 5, hive_dark())
    }

    fn key(key: TermKeyCode, ctrl: bool) -> TermKey {
        TermKey { key, ctrl, alt: false, shift: false }
    }

    fn character(text: &str, ctrl: bool) -> TermKey {
        key(TermKeyCode::Character { text: text.to_owned() }, ctrl)
    }

    #[test]
    fn a_digit_key_sends_the_digit() {
        assert_eq!(encode_key(&mut vt(), &character("2", false)), b"2");
    }

    #[test]
    fn ctrl_c_sends_etx_and_shifted_symbols_keep_their_character() {
        assert_eq!(encode_key(&mut vt(), &character("c", true)), b"\x03");
        assert_eq!(encode_key(&mut vt(), &character(":", false)), b":");
        assert_eq!(encode_key(&mut vt(), &character("A", false)), b"A");
    }

    #[test]
    fn arrows_follow_the_programs_cursor_key_mode() {
        let mut vt = vt();
        assert_eq!(encode_key(&mut vt, &key(TermKeyCode::Up, false)), b"\x1b[A");
        vt.write(b"\x1b[?1h");
        assert_eq!(encode_key(&mut vt, &key(TermKeyCode::Up, false)), b"\x1bOA");
    }

    #[test]
    fn runs_group_equal_styles_and_drop_the_blank_tail() {
        let mut vt = vt();
        vt.write(b"ab\x1b[31mcd\x1b[0m");
        let frame = vt.frame();
        let runs = runs(&frame.rows[0], rgb(0x111318));
        assert_eq!(runs.iter().map(|r| (r.text.as_str(), r.cols)).collect::<Vec<_>>(), [("ab", 2), ("cd", 2)]);
        assert_eq!(runs[1].fg, 0xef6b6b);
    }
}
