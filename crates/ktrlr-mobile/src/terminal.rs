//! One live terminal for the phone: an actor thread owns the libghostty-vt screen (it is not Send) and the core attach.
//! Swift calls the object from any thread; each call is a message to the actor, and `frame` waits for its reply.

use core_client::{Core, Stream};
use ghostty_sys::*;
use ktrlr_vt::{Cell, CellPosition, Cursor, CursorShape, Rgb, SelectionPositions, Theme, Underline, Vt};
use serde_json::{Value, json};
use std::rc::Rc;
use std::sync::{Arc, mpsc};

const DEFAULT_CELL: (u32, u32) = (9, 18);
/// The actor answers a close in microseconds; this only bounds the wait when its thread is stuck.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

#[uniffi::export(with_foreign)]
pub trait TerminalListener: Send + Sync {
    /// A frame is ready; Swift calls `frame()` on its next display tick. Not called again until `frame()` ran.
    fn on_dirty(&self);
    /// The stream ended: the program exited, the core dropped the viewer or the connection was lost.
    fn on_closed(&self, reason: String);
}

/// What a terminal screen does while its terminal is not open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum TerminalReopen {
    /// The terminal ended on purpose (its program exited, the core closed the viewer): opening again would find nothing.
    Never,
    /// Open again after this long.
    After { ms: u32 },
    /// Wait for the hub link to come up, or for the person's tap.
    WhenLinked,
}

/// The pause before each try at opening a terminal again. A herdr-core that restarts answers within these; a terminal that is
/// gone for good stops the tries after about 15 s.
const REOPEN_DELAYS_MS: [u32; 5] = [0, 1_000, 2_000, 4_000, 8_000];

/// What to do after a terminal closed with `reason` (as [`TerminalListener::on_closed`] gave it) or failed to open (`None`).
/// `attempts` counts the tries since a terminal last stayed open, and `hub_live` says whether the hub link is up: with the link
/// down a try can only fail, so the screen waits for the link instead.
#[uniffi::export]
pub fn terminal_reopen(reason: Option<String>, attempts: u32, hub_live: bool) -> TerminalReopen {
    if reason.as_deref().is_some_and(|reason| reason != "lost") {
        return TerminalReopen::Never;
    }
    if !hub_live {
        return TerminalReopen::WhenLinked;
    }
    REOPEN_DELAYS_MS.get(attempts as usize).map_or(TerminalReopen::WhenLinked, |ms| TerminalReopen::After { ms: *ms })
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

/// A cell of the visible grid.
#[derive(Clone, Copy, uniffi::Record)]
pub struct TermCell {
    pub col: u16,
    pub row: u16,
}

/// The selection in viewport cells, start before end. A row outside 0..rows is scrolled out of view.
#[derive(uniffi::Record)]
pub struct TermSelection {
    pub start_col: u16,
    pub start_row: i64,
    pub end_col: u16,
    pub end_row: i64,
}

/// How the app paints a character that fills its cell as a shape, as the desktop does (`ktrlr_vt::sprite`).
#[derive(uniffi::Enum)]
pub enum TermSprite {
    /// Drawn from a font.
    Font,
    /// Box drawing: per direction 0 none, 1 light, 2 heavy, 3 double.
    Lines { up: u8, right: u8, down: u8, left: u8 },
    /// Block elements: rectangles in cell fractions, drawn with this opacity.
    Blocks { rects: Vec<TermRect>, alpha: f32 },
    /// Braille: bit n of `dots` is dot n+1 of U+2800.
    Braille { dots: u8 },
}

#[derive(uniffi::Record)]
pub struct TermRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

#[uniffi::export]
pub fn term_sprite(text: String) -> TermSprite {
    let mut chars = text.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else { return TermSprite::Font };
    if let Some([up, right, down, left]) = ktrlr_vt::sprite::lines(c) {
        return TermSprite::Lines { up, right, down, left };
    }
    if let Some((rects, alpha)) = ktrlr_vt::sprite::blocks(c) {
        return TermSprite::Blocks { rects: rects.into_iter().map(|[x0, y0, x1, y1]| TermRect { x0, y0, x1, y1 }).collect(), alpha };
    }
    if ('\u{2800}'..='\u{28FF}').contains(&c) {
        return TermSprite::Braille { dots: (c as u32 - 0x2800) as u8 };
    }
    TermSprite::Font
}

/// The colours of one app theme, as the phone's UI resolved them: `0xrrggbb` each, and the 16 ANSI colours in order. The
/// phone copies them from the desktop's theme tokens (`terminal_foreground`, `background`, `cursor`, `selection`, `ansi0` to
/// `ansi15`), the tokens the desktop's own terminal reads in `src/vt.rs`.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TermPalette {
    pub fg: u32,
    pub bg: u32,
    pub cursor: u32,
    pub selection: u32,
    pub ansi: Vec<u32>,
}

impl TermPalette {
    /// Nothing but a palette with all 16 ANSI colours draws; a short list from a caller is a bug there, not a reason to guess colours.
    fn to_theme(&self) -> Option<Theme> {
        let ansi: [u32; 16] = self.ansi.as_slice().try_into().ok()?;
        Some(Theme { fg: rgb(self.fg), bg: rgb(self.bg), cursor: rgb(self.cursor), selection_bg: rgb(self.selection), palette16: ansi.map(rgb), minimum_contrast: 1.0 })
    }
}

#[derive(uniffi::Record)]
pub struct TermFrame {
    pub cols: u16,
    pub rows: u16,
    /// Rows that changed since the last frame; every row after a resize, a scroll or a theme change.
    pub dirty: Vec<TermRow>,
    pub cursor: TermCursor,
    pub scrollbar: TermScrollbar,
    /// The program takes the wheel (mouse tracking, or the alternate screen), so there is no scrollback to drag through and the
    /// scrollbar says nothing about where the view is.
    pub app_scrolls: bool,
    pub theme_bg: u32,
    pub selection: Option<TermSelection>,
    /// Set when the program changed it since the last frame.
    pub title: Option<String>,
}

enum Event {
    Frame(mpsc::Sender<TermFrame>),
    Resize { cols: u16, rows: u16, cell: (u32, u32) },
    Palette(Theme),
    Key(TermKey),
    Text(String),
    Paste(String),
    Scroll { rows: i32, at: TermCell },
    ScrollToBottom,
    Select { from: TermCell, to: TermCell },
    SelectWord(TermCell),
    ClearSelection,
    SelectionText(mpsc::Sender<Option<String>>),
    Stream(Stream),
    Close(mpsc::Sender<()>),
}

#[derive(uniffi::Object)]
pub struct Terminal {
    events: mpsc::Sender<Event>,
}

impl Terminal {
    /// Attaches to `address` and starts the actor. Blocks until the core answers the attach.
    pub fn open(core: Arc<Core>, address: &str, cols: u16, rows: u16, palette: &TermPalette, listener: Arc<dyn TerminalListener>) -> Result<Terminal, String> {
        Terminal::open_leased(core, Arc::new(()), address, cols, rows, palette, listener)
    }

    /// `open`, with something that must outlive the terminal: the hub's lease on the core channel, which closes the channel when it drops.
    pub(crate) fn open_leased(
        core: Arc<Core>,
        lease: Arc<dyn std::any::Any + Send + Sync>,
        address: &str,
        cols: u16,
        rows: u16,
        palette: &TermPalette,
        listener: Arc<dyn TerminalListener>,
    ) -> Result<Terminal, String> {
        let theme = palette.to_theme().ok_or_else(|| format!("a palette has 16 ansi colours, not {}", palette.ansi.len()))?;
        let (events, inbox) = mpsc::channel();
        let (ready_tx, ready) = mpsc::channel();
        let address = address.to_owned();
        let sender = events.clone();
        std::thread::Builder::new()
            .name("terminal".into())
            .spawn(move || match Actor::attach(core, &address, cols, rows, theme, listener, &sender) {
                Ok(mut actor) => {
                    let _ = ready_tx.send(Ok(()));
                    actor.run(inbox);
                    drop(lease);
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

    /// The phone's size in cells and one cell's size in pixels. Call it after every layout change (rotation,
    /// keyboard); the terminal takes the phone's size while it is open.
    pub fn resize(&self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) {
        let _ = self.events.send(Event::Resize { cols, rows, cell: (cell_w.max(1), cell_h.max(1)) });
    }

    /// Draws the terminal in another theme's colours, live: the screen keeps its text and the next frame carries every row again.
    /// A palette without 16 ANSI colours changes nothing.
    pub fn set_palette(&self, palette: TermPalette) {
        if let Some(theme) = palette.to_theme() {
            let _ = self.events.send(Event::Palette(theme));
        }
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

    /// Scrolls like a wheel turn over the visible cell `at`; positive rows show older output. On the primary screen that moves
    /// the viewport through the scrollback. A program that tracks the mouse gets wheel reports, and one on the alternate screen
    /// without mouse tracking gets arrow keys, as on the desktop (`Terminal::scroll` in `src/terminal.rs`).
    pub fn scroll(&self, rows: i32, at: TermCell) {
        let _ = self.events.send(Event::Scroll { rows, at });
    }

    pub fn scroll_to_bottom(&self) {
        let _ = self.events.send(Event::ScrollToBottom);
    }

    /// Selects the cells from one visible cell to another, in either order. The selection stays on the text when the view scrolls.
    pub fn select(&self, from: TermCell, to: TermCell) {
        let _ = self.events.send(Event::Select { from, to });
    }

    /// Selects the word at a visible cell.
    pub fn select_word(&self, at: TermCell) {
        let _ = self.events.send(Event::SelectWord(at));
    }

    pub fn clear_selection(&self) {
        let _ = self.events.send(Event::ClearSelection);
    }

    /// The selected text, with wrapped lines joined; None when nothing is selected.
    pub fn selection_text(&self) -> Option<String> {
        let (reply, text) = mpsc::channel();
        let _ = self.events.send(Event::SelectionText(reply));
        text.recv().ok().flatten()
    }

    /// Detaches and returns once that is sent, so the core gives the desktop its size back. Safe to call twice.
    pub fn close(&self) {
        let (done, sent) = mpsc::channel();
        if self.events.send(Event::Close(done)).is_ok() {
            let _ = sent.recv_timeout(CLOSE_WAIT);
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let (done, _) = mpsc::channel();
        let _ = self.events.send(Event::Close(done));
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
            app_scrolls: false,
            theme_bg: 0,
            selection: None,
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
    /// The grid this viewer last asked for (a core without size control).
    current: (u16, u16),
    shown: Vec<Rc<Vec<Cell>>>,
    show_all: bool,
    listener: Arc<dyn TerminalListener>,
    theme: Theme,
    notified: bool,
    address: String,
    events: mpsc::Sender<Event>,
}

impl Actor {
    /// Attaches at the phone's size. With size control the core gives this viewer the lead; without it the attach resizes the
    /// terminal. Either way the core gives the desktop its size back when this attach ends.
    fn attach(core: Arc<Core>, address: &str, cols: u16, rows: u16, theme: Theme, listener: Arc<dyn TerminalListener>, events: &mpsc::Sender<Event>) -> Result<Actor, String> {
        let attached = core.attach(address, cols, rows, display_facts(&theme, DEFAULT_CELL), false).map_err(|e| format!("{e:#}"))?;
        let (channel, size_control) = forward(attached, events).map_err(|e| e.to_string())?;
        let mut vt = Vt::new(cols, rows, theme.clone());
        vt.resize(cols, rows, DEFAULT_CELL.0, DEFAULT_CELL.1);
        vt.set_core_size_reports(size_control);
        Ok(Actor {
            vt,
            core,
            channel,
            size_control,
            cell: DEFAULT_CELL,
            current: (cols, rows),
            shown: Vec::new(),
            show_all: true,
            listener,
            theme,
            notified: false,
            address: address.to_owned(),
            events: events.clone(),
        })
    }

    /// The core took the size control away (another viewer claimed it); attach again as the desktop does.
    fn reattach(&mut self) {
        let attached = self.core.attach(&self.address, self.vt.cols, self.vt.rows, display_facts(&self.theme, self.cell), true);
        match attached.map_err(|e| e.to_string()).and_then(|attached| forward(attached, &self.events).map_err(|e| e.to_string())) {
            Ok((channel, size_control)) => {
                self.channel = channel;
                self.size_control = size_control;
                self.show_all = true;
                self.changed();
            }
            Err(_) => self.listener.on_closed("lost".to_owned()),
        }
    }

    fn run(&mut self, inbox: mpsc::Receiver<Event>) {
        while let Ok(event) = inbox.recv() {
            match event {
                Event::Close(done) => {
                    self.core.detach(self.channel);
                    let _ = done.send(());
                    return;
                }
                Event::Frame(reply) => {
                    let _ = reply.send(self.frame());
                }
                Event::Resize { cols, rows, cell } => self.resize(cols, rows, cell),
                Event::Palette(theme) => self.set_theme(theme),
                Event::Key(key) => {
                    let bytes = encode_key(&mut self.vt, &key);
                    self.type_bytes(&bytes);
                }
                Event::Text(text) => self.type_bytes(text.replace("\r\n", "\r").replace('\n', "\r").as_bytes()),
                Event::Paste(text) => {
                    let bytes = self.vt.paste_bytes(&text);
                    self.type_bytes(&bytes);
                }
                Event::Scroll { rows, at } => match wheel_input(&mut self.vt, rows, at, self.cell) {
                    Some(bytes) => {
                        self.core.input(self.channel, &bytes);
                    }
                    None => {
                        self.vt.scroll_viewport(-(rows as isize));
                        self.changed();
                    }
                },
                Event::ScrollToBottom => {
                    self.vt.scroll_to_bottom();
                    self.changed();
                }
                Event::Select { from, to } => {
                    let offset = self.vt.scrollbar().offset;
                    let screen = |cell: TermCell| CellPosition { row: (offset + u64::from(cell.row)) as u32, col: cell.col };
                    if self.vt.select_at(Some(screen(from)), Some(screen(to)), "cell").is_ok() {
                        self.changed();
                    }
                }
                Event::SelectWord(at) => {
                    let position = CellPosition { row: (self.vt.scrollbar().offset + u64::from(at.row)) as u32, col: at.col };
                    if self.vt.select_at(Some(position), None, "word").is_ok() {
                        self.changed();
                    }
                }
                Event::ClearSelection => {
                    self.vt.clear_selection();
                    self.changed();
                }
                Event::SelectionText(reply) => {
                    let _ = reply.send(self.vt.selection_text());
                }
                Event::Stream(item) => self.stream(item),
            }
        }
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
            Stream::SizeControl { cols, rows, .. } if self.size_control && cols > 0 && rows > 0 => {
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
        if std::mem::replace(&mut self.cell, cell) != cell {
            self.vt.resize(self.vt.cols, self.vt.rows, cell.0, cell.1);
            self.core.facts(self.channel, &display_facts(&self.theme, cell));
        }
        self.fit(cols, rows);
    }

    fn set_theme(&mut self, theme: Theme) {
        if theme == self.theme {
            return;
        }
        self.vt.set_theme(theme.clone());
        self.theme = theme;
        // Programs that ask for the default colours (OSC 10/11) see the new ones, as the desktop's refresh does.
        self.core.facts(self.channel, &display_facts(&self.theme, self.cell));
        self.show_all = true;
        self.changed();
    }

    /// Asks for the phone's grid.
    fn fit(&mut self, cols: u16, rows: u16) {
        if self.size_control {
            // The core answers with SizeControl, which resizes the screen.
            self.core.facts(self.channel, &json!({"size": {"cols": cols, "rows": rows}}));
        } else if (cols, rows) != self.current {
            self.current = (cols, rows);
            self.vt.resize(cols, rows, self.cell.0, self.cell.1);
            self.core.resize(self.channel, cols, rows);
            let replies = self.vt.take_replies();
            self.core.automatic_input(self.channel, &replies);
            self.show_all = true;
            self.changed();
        }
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
            app_scrolls: wheel_goes_to_program(&self.vt),
            theme_bg: pack(frame.bg),
            selection: self.vt.selection_positions().map(|s| viewport_selection(s, scrollbar.offset)),
            title: self.vt.take_title(),
        }
    }
}

fn wheel_goes_to_program(vt: &Vt) -> bool {
    vt.mouse_tracking() || vt.alt_screen()
}

/// The bytes a wheel turn of `rows` sends to the program, or None when the terminal scrolls its own history. Mouse tracking
/// wins over the alternate screen, and Shift is never held on a phone, so the desktop's override does not apply.
fn wheel_input(vt: &mut Vt, rows: i32, at: TermCell, cell: (u32, u32)) -> Option<Vec<u8>> {
    let up = rows > 0;
    let count = rows.unsigned_abs() as usize;
    if vt.mouse_tracking() {
        let (cell_w, cell_h) = (cell.0 as f32, cell.1 as f32);
        let (x, y) = ((f32::from(at.col) + 0.5) * cell_w, (f32::from(at.row) + 0.5) * cell_h);
        let size = (u32::from(vt.cols), u32::from(vt.rows), cell_w, cell_h);
        let button = if up { GHOSTTY_MOUSE_BUTTON_FOUR } else { GHOSTTY_MOUSE_BUTTON_FIVE };
        let mut out = Vec::new();
        for _ in 0..count {
            out.extend(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_PRESS, Some(button), 0, x, y, size, false));
        }
        Some(out)
    } else if vt.alt_screen() {
        let key = if up { GHOSTTY_KEY_ARROW_UP } else { GHOSTTY_KEY_ARROW_DOWN };
        let mut out = Vec::new();
        for _ in 0..count {
            out.extend(vt.encode_key(key, 0, 0, None, None));
        }
        Some(out)
    } else {
        None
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

fn viewport_selection(selection: SelectionPositions, offset: u64) -> TermSelection {
    let (start, end) = (selection.start, selection.end);
    let (start, end) = if (start.row, start.col) <= (end.row, end.col) { (start, end) } else { (end, start) };
    TermSelection { start_col: start.col, start_row: i64::from(start.row) - offset as i64, end_col: end.col, end_row: i64::from(end.row) - offset as i64 }
}

fn pack(c: Rgb) -> u32 {
    (c.0 as u32) << 16 | (c.1 as u32) << 8 | c.2 as u32
}

fn rgb(hex: u32) -> Rgb {
    Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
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
    let mut after_wide = false;
    for cell in cells {
        if std::mem::take(&mut skip_tail) {
            continue;
        }
        skip_tail = cell.wide;
        let was_wide = std::mem::replace(&mut after_wide, cell.wide);
        let fg = if cell.faint { blend(cell.fg, cell.painted_bg().unwrap_or(default_bg)) } else { cell.fg };
        let (fg, bg) = (pack(fg), cell.painted_bg().map(pack));
        let underline = underline_code(cell.underline);
        let text = if cell.text.is_empty() { " " } else { cell.text.as_str() };
        let cols = if cell.wide { 2 } else { 1 };
        match runs.last_mut() {
            // A wide cell stays a run of its own, so the app knows which glyph spans two cells.
            Some(run) if !cell.wide && !was_wide && run.fg == fg && run.bg == bg && run.bold == cell.bold && run.italic == cell.italic && run.underline == underline && run.strike == cell.strike => {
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

    #[test]
    fn a_lost_terminal_is_opened_again_and_one_that_ended_is_not() {
        use TerminalReopen::*;
        let cases: &[(Option<&str>, u32, bool, TerminalReopen)] = &[
            (Some("lost"), 0, true, After { ms: 0 }),
            (Some("lost"), 1, true, After { ms: 1_000 }),
            (None, 2, true, After { ms: 2_000 }),
            (None, 4, true, After { ms: 8_000 }),
            // Five tries failed: the next one is the person's, or the link's when it comes back.
            (None, 5, true, WhenLinked),
            (Some("lost"), 9, true, WhenLinked),
            (Some("lost"), 0, false, WhenLinked),
            (None, 0, false, WhenLinked),
            (Some("exited"), 0, true, Never),
            (Some("ended"), 0, false, Never),
        ];
        for (reason, attempts, hub_live, want) in cases {
            assert_eq!(terminal_reopen(reason.map(str::to_owned), *attempts, *hub_live), *want, "{reason:?} after {attempts} tries, hub live: {hub_live}");
        }
    }

    fn palette(bg: u32, ansi0: u32) -> TermPalette {
        TermPalette { fg: 0xc9ccd1, bg, cursor: 0xe5a33a, selection: 0x614b26, ansi: (0..16).map(|i| if i == 0 { ansi0 } else { HIVE_ANSI[i as usize] }).collect() }
    }

    const HIVE_ANSI: [u32; 16] = [0x1f2329, 0xef6b6b, 0x4ec27a, 0xe5a33a, 0x5b8def, 0xb48ef0, 0x5fc0d6, 0xc9ccd1, 0x4a4e55, 0xff8585, 0x6fd896, 0xf2bb5c, 0x7aa5f5, 0xc9a6ff, 0x7fd4e6, 0xf2f3f5];

    fn vt() -> Vt {
        Vt::new(20, 5, palette(0x111318, 0x1f2329).to_theme().unwrap())
    }

    #[test]
    fn a_palette_becomes_the_terminals_theme_and_needs_all_16_ansi_colours() {
        let theme = palette(0x101112, 0x202122).to_theme().unwrap();
        assert_eq!((theme.bg, theme.fg, theme.cursor, theme.selection_bg), (Rgb(0x10, 0x11, 0x12), Rgb(0xc9, 0xcc, 0xd1), Rgb(0xe5, 0xa3, 0x3a), Rgb(0x61, 0x4b, 0x26)));
        assert_eq!(theme.palette16[0], Rgb(0x20, 0x21, 0x22));
        assert_eq!(theme.palette16[15], Rgb(0xf2, 0xf3, 0xf5));
        let short = TermPalette { ansi: vec![0; 15], ..palette(0, 0) };
        assert!(short.to_theme().is_none());
    }

    #[test]
    fn switching_the_theme_recolours_text_already_on_screen() {
        let mut vt = Vt::new(20, 3, palette(0x111318, 0x1f2329).to_theme().unwrap());
        vt.write(b"\x1b[31mred");
        let before = vt.frame();
        assert_eq!(before.bg, Rgb(0x11, 0x13, 0x18));
        let light = TermPalette { ansi: (0..16).map(|i| if i == 1 { 0xc62a2a } else { 0x808080 }).collect(), ..palette(0xffffff, 0) };
        vt.set_theme(light.to_theme().unwrap());
        let after = vt.frame();
        assert_eq!(after.bg, Rgb(0xff, 0xff, 0xff));
        assert_eq!(after.rows[0][0].fg, Rgb(0xc6, 0x2a, 0x2a));
    }

    const CELL: (u32, u32) = (10, 20);

    fn at(col: u16, row: u16) -> TermCell {
        TermCell { col, row }
    }

    #[test]
    fn the_primary_screen_scrolls_its_own_history() {
        let mut vt = vt();
        assert_eq!(wheel_input(&mut vt, 3, at(0, 0), CELL), None);
        assert!(!wheel_goes_to_program(&vt));
    }

    #[test]
    fn the_alternate_screen_gets_arrow_keys_one_per_row() {
        let mut vt = vt();
        vt.write(b"\x1b[?1049h");
        assert!(wheel_goes_to_program(&vt));
        assert_eq!(wheel_input(&mut vt, 2, at(0, 0), CELL).unwrap(), b"\x1b[A\x1b[A");
        assert_eq!(wheel_input(&mut vt, -1, at(0, 0), CELL).unwrap(), b"\x1b[B");
        vt.write(b"\x1b[?1h");
        assert_eq!(wheel_input(&mut vt, 1, at(0, 0), CELL).unwrap(), b"\x1bOA", "application cursor keys");
    }

    #[test]
    fn a_program_that_tracks_the_mouse_gets_wheel_reports_at_the_touched_cell() {
        let mut vt = vt();
        vt.write(b"\x1b[?1000h\x1b[?1006h");
        assert!(wheel_goes_to_program(&vt));
        assert_eq!(wheel_input(&mut vt, 2, at(4, 2), CELL).unwrap(), b"\x1b[<64;5;3M\x1b[<64;5;3M");
        assert_eq!(wheel_input(&mut vt, -1, at(0, 0), CELL).unwrap(), b"\x1b[<65;1;1M");
    }

    #[test]
    fn mouse_tracking_wins_over_the_alternate_screen_and_ends_with_the_program() {
        let mut vt = vt();
        vt.write(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h");
        assert_eq!(wheel_input(&mut vt, 1, at(0, 0), CELL).unwrap(), b"\x1b[<64;1;1M");
        vt.write(b"\x1b[?1000l\x1b[?1049l");
        assert_eq!(wheel_input(&mut vt, 1, at(0, 0), CELL), None);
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
    fn a_wide_character_is_a_run_of_two_cells_on_its_own() {
        let mut vt = vt();
        vt.write("ab日本cd".as_bytes());
        let frame = vt.frame();
        let runs = runs(&frame.rows[0], rgb(0x111318));
        assert_eq!(runs.iter().take(3).map(|r| (r.text.as_str(), r.cols)).collect::<Vec<_>>(), [("ab", 2), ("日", 2), ("本", 2)]);
        assert!(runs[3].text.starts_with("cd"), "the narrow text after a wide character starts a new run");
    }

    #[test]
    fn box_drawing_and_blocks_are_sprites_and_letters_are_not() {
        assert!(matches!(term_sprite("┌".into()), TermSprite::Lines { up: 0, right: 1, down: 1, left: 0 }));
        assert!(matches!(term_sprite("█".into()), TermSprite::Blocks { alpha, .. } if alpha == 1.0));
        assert!(matches!(term_sprite("⠁".into()), TermSprite::Braille { dots: 1 }));
        assert!(matches!(term_sprite("a".into()), TermSprite::Font));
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
