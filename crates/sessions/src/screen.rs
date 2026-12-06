//! A terminal's screen as the daemon reads it: text, and which cells are dim.
//!
//! Core's `terminal.read` gives plain text only. A watch-only attach gives the
//! screen as one paint, the escape sequences a viewer would draw it with, and
//! this module replays that paint onto a grid. Only what a paint uses is
//! interpreted (cursor moves, erases, SGR dim); everything else is skipped,
//! because the grid exists to tell typed text from dim suggestions, not to
//! render.

use unicode_width::UnicodeWidthChar;

/// The screen, line by line. `styled` says whether dim cells are known.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    lines: Vec<Vec<Cell>>,
    styled: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Cell {
    /// The character and any zero-width marks on it; empty for the right half of a wide character.
    text: String,
    dim: bool,
}

impl Cell {
    fn blank() -> Self {
        Cell { text: " ".into(), dim: false }
    }
}

impl Screen {
    /// A plain-text read: nothing is known to be dim.
    pub fn plain(text: &str) -> Self {
        let lines = text.lines().map(|line| line.chars().map(|c| Cell { text: c.into(), dim: false }).collect()).collect();
        Screen { lines, styled: false }
    }

    /// Replays a viewer's paint of a `cols` x `rows` terminal.
    pub fn from_paint(paint: &[u8], cols: u16, rows: u16) -> Self {
        let mut grid = Grid::new(cols.max(1) as usize, rows.max(1) as usize);
        grid.feed(&String::from_utf8_lossy(paint));
        Screen { lines: grid.cells, styled: true }
    }

    /// Whether this screen came from a styled read.
    pub fn styled(&self) -> bool {
        self.styled
    }

    /// The screen as plain text, as `terminal.read` gives it.
    pub fn text(&self) -> String {
        self.render(|_| false)
    }

    /// The screen with dim cells blanked: what is left is what the program prints at normal weight.
    pub fn undimmed_text(&self) -> String {
        self.render(|cell| cell.dim)
    }

    fn render(&self, blank: impl Fn(&Cell) -> bool) -> String {
        let lines: Vec<String> = self
            .lines
            .iter()
            .map(|line| line.iter().map(|cell| if blank(cell) && !cell.text.is_empty() { " " } else { cell.text.as_str() }).collect::<String>().trim_end().to_owned())
            .collect();
        lines.join("\n").trim_end().to_owned()
    }
}

struct Grid {
    cols: usize,
    rows: usize,
    cells: Vec<Vec<Cell>>,
    row: usize,
    col: usize,
    /// The cursor sits past the last column: the next character wraps.
    wrap_next: bool,
    dim: bool,
    saved: (usize, usize),
}

impl Grid {
    fn new(cols: usize, rows: usize) -> Self {
        Grid { cols, rows, cells: vec![vec![Cell::blank(); cols]; rows], row: 0, col: 0, wrap_next: false, dim: false, saved: (0, 0) }
    }

    fn feed(&mut self, text: &str) {
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\x1b' => match chars.next() {
                    Some('[') => {
                        let mut body = String::new();
                        for c in chars.by_ref() {
                            if ('\x40'..='\x7e').contains(&c) {
                                self.csi(&body, c);
                                break;
                            }
                            body.push(c);
                        }
                    }
                    // OSC, DCS, APC, PM and SOS strings end at BEL or ST (ESC \).
                    Some(']' | 'P' | '_' | '^' | 'X') => {
                        while let Some(c) = chars.next() {
                            if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                                break;
                            }
                        }
                    }
                    Some('(' | ')' | '*' | '+' | '-' | '.' | '/' | '#' | '%' | ' ') => {
                        chars.next();
                    }
                    Some('7') => self.saved = (self.row, self.col),
                    Some('8') => (self.row, self.col) = self.saved,
                    Some('D') => self.line_feed(),
                    Some('E') => {
                        self.col = 0;
                        self.line_feed();
                    }
                    Some('M') => self.row = self.row.saturating_sub(1),
                    Some('c') => *self = Grid::new(self.cols, self.rows),
                    _ => {}
                },
                '\r' => self.move_to(self.row, 0),
                '\n' | '\x0b' | '\x0c' => {
                    self.wrap_next = false;
                    self.line_feed();
                }
                '\t' => self.move_to(self.row, ((self.col / 8) + 1) * 8),
                '\x08' => self.move_to(self.row, self.col.saturating_sub(1)),
                c if c.is_control() => {}
                c => self.print(c),
            }
        }
    }

    fn print(&mut self, c: char) {
        let width = c.width().unwrap_or(0);
        if width == 0 {
            let at = if self.wrap_next { self.col } else { self.col.saturating_sub(1) };
            if let Some(cell) = self.cells[self.row][..=at.min(self.cols - 1)].iter_mut().rev().find(|cell| !cell.text.is_empty()) {
                cell.text.push(c);
            }
            return;
        }
        if self.wrap_next || self.col + width > self.cols {
            self.col = 0;
            self.line_feed();
        }
        self.wrap_next = false;
        self.cells[self.row][self.col] = Cell { text: c.into(), dim: self.dim };
        if width == 2 && self.col + 1 < self.cols {
            self.cells[self.row][self.col + 1] = Cell { text: String::new(), dim: self.dim };
        }
        if self.col + width >= self.cols {
            self.col = self.cols - 1;
            self.wrap_next = true;
        } else {
            self.col += width;
        }
    }

    fn line_feed(&mut self) {
        if self.row + 1 < self.rows {
            self.row += 1;
        } else {
            self.cells.remove(0);
            self.cells.push(vec![Cell::blank(); self.cols]);
        }
    }

    fn move_to(&mut self, row: usize, col: usize) {
        self.row = row.min(self.rows - 1);
        self.col = col.min(self.cols - 1);
        self.wrap_next = false;
    }

    fn erase(&mut self, row: usize, cols: std::ops::Range<usize>) {
        let end = cols.end.min(self.cols);
        for cell in &mut self.cells[row][cols.start.min(end)..end] {
            *cell = Cell::blank();
        }
    }

    fn csi(&mut self, body: &str, last: char) {
        // Private (`?`, `>`, `=`, `<`) and intermediate-byte sequences set modes a grid has no use for.
        if body.starts_with(['?', '>', '=', '<']) || body.chars().any(|c| ('\x20'..='\x2f').contains(&c)) {
            return;
        }
        let params: Vec<usize> = body.split(';').map(|p| p.split(':').next().unwrap_or("").parse().unwrap_or(0)).collect();
        let n = |i: usize| params.get(i).copied().filter(|&p| p > 0).unwrap_or(1);
        let (row, col) = (self.row, self.col);
        match last {
            'H' | 'f' => self.move_to(n(0) - 1, n(1) - 1),
            'G' | '`' => self.move_to(row, n(0) - 1),
            'd' => self.move_to(n(0) - 1, col),
            'A' => self.move_to(row.saturating_sub(n(0)), col),
            'B' | 'e' => self.move_to(row + n(0), col),
            'C' | 'a' => self.move_to(row, col + n(0)),
            'D' => self.move_to(row, col.saturating_sub(n(0))),
            'E' => self.move_to(row + n(0), 0),
            'F' => self.move_to(row.saturating_sub(n(0)), 0),
            'J' => {
                let whole_rows = match params[0] {
                    0 => {
                        self.erase(row, col..self.cols);
                        row + 1..self.rows
                    }
                    1 => {
                        self.erase(row, 0..col + 1);
                        0..row
                    }
                    _ => 0..self.rows,
                };
                for r in whole_rows {
                    self.erase(r, 0..self.cols);
                }
            }
            'K' => match params[0] {
                0 => self.erase(row, col..self.cols),
                1 => self.erase(row, 0..col + 1),
                _ => self.erase(row, 0..self.cols),
            },
            'X' => self.erase(row, col..col + n(0)),
            'P' => {
                let line = &mut self.cells[row];
                let count = n(0).min(self.cols - col);
                line.drain(col..col + count);
                line.extend(std::iter::repeat_n(Cell::blank(), count));
            }
            '@' => {
                let line = &mut self.cells[row];
                let count = n(0).min(self.cols - col);
                line.truncate(self.cols - count);
                line.splice(col..col, std::iter::repeat_n(Cell::blank(), count));
            }
            'L' | 'M' => {
                let count = n(0).min(self.rows - row);
                for _ in 0..count {
                    if last == 'L' {
                        self.cells.pop();
                        self.cells.insert(row, vec![Cell::blank(); self.cols]);
                    } else {
                        self.cells.remove(row);
                        self.cells.push(vec![Cell::blank(); self.cols]);
                    }
                }
            }
            'm' => self.sgr(body),
            _ => {}
        }
    }

    fn sgr(&mut self, body: &str) {
        let mut params = body.split(';');
        while let Some(param) = params.next() {
            // `38:2::r:g:b` carries its colour in one parameter; `38;2;r;g;b` spreads it over the next ones.
            let colon = param.contains(':');
            match param.split(':').next().unwrap_or("").parse::<u16>().unwrap_or(0) {
                0 | 22 => self.dim = false,
                2 => self.dim = true,
                38 | 48 | 58 if !colon => match params.next() {
                    Some("5") => {
                        params.next();
                    }
                    Some("2") => {
                        params.nth(2);
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(bytes: &str) -> Screen {
        Screen::from_paint(bytes.as_bytes(), 20, 5)
    }

    #[test]
    fn dim_text_is_blanked_and_kept_in_the_plain_text() {
        let screen = paint("\x1b[H\x1b[2Jhi\r\n❯\u{a0}\x1b[0m\x1b[2mTry \"x\"\x1b[0m\r\nend");
        assert_eq!(screen.text(), "hi\n❯\u{a0}Try \"x\"\nend");
        assert_eq!(screen.undimmed_text(), "hi\n❯\nend");
        assert!(screen.styled());
    }

    #[test]
    fn bold_off_also_ends_dim_and_colour_arguments_are_not_attributes() {
        let screen = paint("\x1b[2ma\x1b[22mb\x1b[38;2;2;2;2mc\x1b[38;5;2md\x1b[38:2::2:2:2me\x1b[1;2mf");
        assert_eq!(screen.undimmed_text(), " bcde");
    }

    #[test]
    fn cursor_moves_and_erases_place_text() {
        let screen = paint("abcdef\x1b[1;3H\x1b[K\x1b[3;5HX\x1b[2;1Hyy\x1b[1Gz");
        assert_eq!(screen.text(), "ab\nzy\n    X");
        let screen = paint("12345\x1b[1;2H\x1b[2P\x1b[1;1H\x1b[1@");
        assert_eq!(screen.text(), " 145");
    }

    #[test]
    fn long_lines_wrap_and_the_bottom_scrolls() {
        let screen = Screen::from_paint(b"abcdefgh\r\n1\r\n2\r\n3", 4, 3);
        assert_eq!(screen.text(), "1\n2\n3");
        let screen = Screen::from_paint(b"abcdef", 4, 3);
        assert_eq!(screen.text(), "abcd\nef");
        let screen = Screen::from_paint(b"abcd\r\nx", 4, 3);
        assert_eq!(screen.text(), "abcd\nx", "a line that fills the width does not wrap before its own line feed");
    }

    #[test]
    fn wide_and_combining_characters_take_their_cells() {
        let screen = paint("界x\x1b[1;4Hy\r\ne\u{301}!");
        assert_eq!(screen.text(), "界xy\ne\u{301}!");
    }

    #[test]
    fn strings_and_modes_print_nothing() {
        let screen = paint("\x1b]2;title\x07\x1b]7501;state=idle\x1b\\\x1b[?2004l\x1b[=0;1u\x1b[!p\x1b(Bok\x18");
        assert_eq!(screen.text(), "ok");
    }

    #[test]
    fn a_plain_read_has_no_dim_cells() {
        let screen = Screen::plain("❯ Try \"x\"\n");
        assert!(!screen.styled());
        assert_eq!(screen.undimmed_text(), screen.text());
    }
}
