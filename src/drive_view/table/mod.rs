//! A CSV or TSV file in the Drive reader: a table that draws only the cells it shows. The machine that holds the file
//! reads it (`drive.table`); this view keeps pages of cells (`pages`), asks for the ones a scroll brings into view, and
//! paints the shown rows and columns on one canvas (`paint`), with the header row and the row numbers fixed.
//!
//! While the file is still being indexed, or a sort or filter is being built, the view asks again on a short timer
//! until it is done: that work runs on the file's machine and pushes nothing.

mod data;
mod grid;
mod pages;
mod paint;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState};

pub use data::{Ask, Order, Reply, is_table};
use grid::Columns;
use pages::{BLOCK_COLUMNS, PAGE_ROWS, Pages};

use super::data::{Backend, ReadError};
use crate::settings::{color as c, z};
use crate::ui::{self, tokens};

/// How often the view asks again while the index or a view is being built.
const POLL: Duration = Duration::from_millis(150);
/// A filter is asked for this long after the last key.
const FILTER_DELAY: Duration = Duration::from_millis(250);
/// The first window: what a tall screen shows, so the first answer paints the first screen.
pub const FIRST_ROWS: u32 = PAGE_ROWS as u32;
pub const FIRST_COLUMNS: u32 = BLOCK_COLUMNS as u32;
/// The most rows a copy takes.
const COPY_ROWS: u64 = 10_000;
/// A cell read whole for the full-cell view or a copy, in characters.
const WHOLE_CELL: u32 = 1_000_000;
/// A copy stops once its text passes this size, at a row's end.
const COPY_BYTES: usize = 64 * 1024 * 1024;

/// Sizes in unzoomed pixels; `z` scales them.
const ROW_HEIGHT: f32 = 26.0;
const CELL_PAD: f32 = 8.0;
const MIN_COLUMN: f32 = 48.0;
const MAX_COLUMN: f32 = 420.0;
/// The grab area either side of a header's right edge.
const EDGE_SLOP: f32 = 4.0;
const SCROLLBAR: f32 = 10.0;

/// The first call for a table: the facts and the first screen of cells.
pub fn first_ask() -> Ask {
    Ask { from: 0, count: FIRST_ROWS, column: 0, columns: FIRST_COLUMNS, cell_limit: None, order: Order::default() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellAt {
    /// The row's place in the shown order.
    pub row: u64,
    pub column: usize,
}

enum Drag {
    /// `rows`: a drag that began on a row number selects whole rows.
    Select {
        rows: bool,
    },
    Resize {
        column: usize,
        from_x: f32,
        from_width: f32,
    },
    ThumbY {
        grab: f32,
    },
    ThumbX {
        grab: f32,
    },
}

/// The full-cell view: one cell read whole. It belongs to the cell it opened for, which is the selection.
struct Whole {
    at: CellAt,
    /// The cell's row number in the file, as the row-number column shows it (not its place in a sorted view).
    file_row: Option<u64>,
    text: Option<Result<SharedString, SharedString>>,
}

pub struct TableView {
    backend: Arc<dyn Backend>,
    project: String,
    path: String,
    /// The latest answer's facts (its window is moved into the pages).
    facts: Reply,
    /// The order shown, and the one asked for while it is built.
    order: Order,
    pending: Option<Order>,
    /// Rows the shown order has: the file's, or the built view's.
    shown_rows: u64,
    /// Bumped whenever the pages are thrown away, so a fetch from before lands nowhere.
    generation: u64,
    pages: Pages,
    /// Horizontal and vertical scroll, in zoomed pixels.
    scroll_x: f32,
    scroll_y: f64,
    /// The canvas's bounds on the last frame.
    viewport: Rc<Cell<Bounds<Pixels>>>,
    /// The width of one digit in the table's font on the last frame, which turns sampled widths into pixels.
    char_width: Rc<Cell<f32>>,
    /// Widths the person set by dragging a header edge, in unzoomed pixels.
    resized: HashMap<usize, f32>,
    cursor: Option<CellAt>,
    anchor: Option<CellAt>,
    drag: Option<Drag>,
    whole: Option<Whole>,
    focus: FocusHandle,
    filter: Entity<InputState>,
    error: Option<SharedString>,
    /// The daemon no longer has the shown order's view: no pages are asked for until it is built again.
    shown_lost: bool,
    /// How far the wheel moved past the grid point shown, carried to the next scroll event.
    wheel_rest: (f32, f64),
    /// A short note in the status: what a copy took.
    note: Option<SharedString>,
    _poll: Option<Task<()>>,
    _filter_wait: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl TableView {
    pub fn new(backend: Arc<dyn Backend>, project: String, path: String, first: Reply, window: &mut Window, cx: &mut Context<Self>) -> TableView {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter rows"));
        let watch = cx.subscribe_in(&filter, window, |this: &mut Self, input, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                let text = input.read(cx).value().trim().to_owned();
                this.filter_typed(text, cx);
            }
        });
        let mut view = TableView {
            backend,
            project,
            path,
            facts: Reply::default(),
            order: Order::default(),
            pending: None,
            shown_rows: 0,
            generation: 0,
            pages: Pages::default(),
            scroll_x: 0.0,
            scroll_y: 0.0,
            viewport: Rc::default(),
            char_width: Rc::new(Cell::new(7.0)),
            resized: HashMap::new(),
            cursor: None,
            anchor: None,
            drag: None,
            whole: None,
            focus: cx.focus_handle(),
            filter,
            error: None,
            shown_lost: false,
            wheel_rest: (0.0, 0.0),
            note: None,
            _poll: None,
            _filter_wait: None,
            _subscriptions: vec![watch],
        };
        view.take_first(first, cx);
        view
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn project(&self) -> &str {
        &self.project
    }

    pub fn filter_input(&self) -> &Entity<InputState> {
        &self.filter
    }

    /// The file changed: its new first answer replaces every page, and the scroll stays where it was.
    pub fn reload(&mut self, first: Reply, cx: &mut Context<Self>) {
        self.pages.clear();
        self.generation += 1;
        self.whole = None;
        if !self.order.is_file_order() {
            // The file's first window says nothing of the view's order; it is built again.
            let order = std::mem::take(&mut self.order);
            self.facts = first;
            self.facts.window.clear();
            self.shown_rows = self.facts.rows;
            self.ask_order(order, cx);
            return;
        }
        self.take_first(first, cx);
    }

    fn take_first(&mut self, mut first: Reply, cx: &mut Context<Self>) {
        let window = std::mem::take(&mut first.window);
        self.facts = first;
        self.shown_rows = self.facts.rows;
        self.pages.put((0, 0), window);
        self.keep_asking(cx);
        cx.notify();
    }

    /// Words for the reader's top bar: the size, or what is being worked on.
    pub fn status(&self) -> SharedString {
        let rows = |n: u64| format!("{} {}", thousands(n), if n == 1 { "row" } else { "rows" });
        if let Some(note) = &self.note {
            return note.clone();
        }
        if !self.facts.complete {
            let share = self.facts.indexed as f64 / self.facts.size.max(1) as f64 * 100.0;
            return format!("Reading... {} ({share:.0}%)", rows(self.facts.rows)).into();
        }
        if let Some(pending) = &self.pending {
            return if pending.filter != self.order.filter { "Filtering..." } else { "Sorting..." }.into();
        }
        let columns = self.facts.widths.len();
        let columns = format!("{columns} {}", if columns == 1 { "column" } else { "columns" });
        if self.order.filter.is_empty() { format!("{} \u{b7} {columns}", rows(self.shown_rows)).into() } else { format!("{} of {}", thousands(self.shown_rows), rows(self.facts.rows)).into() }
    }

    // ---- Asking the daemon ----

    /// Asks for the facts again on a timer while the index or a view is being built.
    fn keep_asking(&mut self, cx: &mut Context<Self>) {
        let busy = !self.facts.complete || self.pending.is_some();
        if !busy || self._poll.is_some() {
            return;
        }
        let backend = self.backend.clone();
        let (project, path) = (self.project.clone(), self.path.clone());
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let Ok(order) = this.update(cx, |this, _| this.pending.clone().unwrap_or_else(|| this.order.clone())) else { return };
                let ask = Ask { count: 0, order, ..first_ask() };
                let (backend, project, path) = (backend.clone(), project.clone(), path.clone());
                let reply = crate::daemon::spawn_calls(cx.background_executor(), move || backend.table(&project, &path, &ask)).await;
                let done = this.update(cx, |this, cx| this.took_facts(reply, cx)).unwrap_or(true);
                if done {
                    return;
                }
            }
        }));
    }

    /// Takes an answer's facts; answers whether nothing is left to wait for.
    fn took_facts(&mut self, reply: Result<Reply, ReadError>, cx: &mut Context<Self>) -> bool {
        let reply = match reply {
            Ok(reply) => reply,
            Err(e) => {
                self.error = Some(e.message().to_owned().into());
                self.pending = None;
                self._poll = None;
                cx.notify();
                return true;
            }
        };
        let grew = reply.rows != self.facts.rows;
        let view = reply.view;
        self.facts = Reply { window: Vec::new(), ..reply };
        if grew {
            self.pages.drop_short();
        }
        match (&self.pending, view) {
            (Some(_), Some((rows, true))) => {
                self.order = self.pending.take().unwrap_or_default();
                self.shown_rows = rows;
                self.shown_lost = false;
                self.pages.clear();
                self.generation += 1;
                self.clamp_after_order();
            }
            (Some(pending), None) if pending.is_file_order() => {
                self.pending = None;
                self.order = Order::default();
                self.shown_rows = self.facts.rows;
                self.shown_lost = false;
                self.pages.clear();
                self.generation += 1;
                self.clamp_after_order();
            }
            (None, _) if self.order.is_file_order() => self.shown_rows = self.facts.rows,
            _ => {}
        }
        let done = self.facts.complete && self.pending.is_none();
        if done {
            self._poll = None;
        }
        cx.notify();
        done
    }

    fn clamp_after_order(&mut self) {
        self.cursor = self.cursor.filter(|at| at.row < self.shown_rows);
        self.anchor = self.anchor.filter(|at| at.row < self.shown_rows);
        self.whole = None;
    }

    /// Asks for the pages the shown cells need.
    fn fetch_shown(&mut self, rows: Range<u64>, columns: Range<usize>, cx: &mut Context<Self>) {
        if self.error.is_some() || self.shown_lost {
            return;
        }
        for key in self.pages.wanted(rows, columns, self.shown_rows) {
            let ask = Ask { from: key.0 * PAGE_ROWS, count: PAGE_ROWS as u32, column: (key.1 * BLOCK_COLUMNS) as u32, columns: BLOCK_COLUMNS as u32, cell_limit: None, order: self.order.clone() };
            let (backend, project, path, generation) = (self.backend.clone(), self.project.clone(), self.path.clone(), self.generation);
            let fetch = crate::daemon::spawn_calls(cx.background_executor(), move || backend.table(&project, &path, &ask));
            cx.spawn(async move |this, cx| {
                let reply = fetch.await;
                this.update(cx, |this, cx| {
                    if this.generation != generation {
                        return;
                    }
                    match reply {
                        Ok(mut reply) => {
                            let window = std::mem::take(&mut reply.window);
                            match reply.view {
                                Some((_, false)) => {
                                    // The daemon dropped the shown view (evicted, or its file changed): build it again
                                    // through the poll, which paces the asks, instead of asking for pages at once.
                                    this.pages.failed(key);
                                    this.shown_lost = true;
                                    if this.pending.is_none() {
                                        this.pending = Some(this.order.clone());
                                        this.keep_asking(cx);
                                    }
                                }
                                view => {
                                    let total = view.map_or(reply.rows, |(rows, _)| rows);
                                    let expected = total.saturating_sub(key.0 * PAGE_ROWS).min(PAGE_ROWS);
                                    if (window.len() as u64) < expected {
                                        // Read while the index was short of it: ask again for the rows there are now.
                                        this.pages.failed(key);
                                    } else {
                                        this.pages.put(key, window);
                                    }
                                }
                            }
                            if this.pending.is_none() {
                                this.took_facts(Ok(reply), cx);
                            }
                        }
                        Err(e) => {
                            this.pages.failed(key);
                            this.error = Some(e.message().to_owned().into());
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn ask_order(&mut self, order: Order, cx: &mut Context<Self>) {
        // Asking again for the order being built must not restart the poll's timer.
        if self.pending.as_ref() == Some(&order) || (order == self.order && self.pending.is_none()) {
            return;
        }
        self.error = None;
        self.pending = Some(order);
        self._poll = None;
        self.keep_asking(cx);
        cx.notify();
    }

    fn filter_typed(&mut self, text: String, cx: &mut Context<Self>) {
        self._filter_wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FILTER_DELAY).await;
            this.update(cx, |this, cx| {
                let mut order = this.pending.clone().unwrap_or_else(|| this.order.clone());
                order.filter = text;
                this.ask_order(order, cx);
            })
            .ok();
        }));
    }

    /// `drive.table_show`: moves the cursor to `row` and `column` and scrolls to it, and asks for a `sort` (a column,
    /// or null for the file's order) and a `filter`. Answers what shows now: a new order shows once the machine has
    /// built it, so `pending` is true until then.
    pub fn show(&mut self, args: &serde_json::Value, window: &mut Window, cx: &mut Context<Self>) -> Result<serde_json::Value, String> {
        let columns = self.facts.header.len();
        let mut order = self.pending.clone().unwrap_or_else(|| self.order.clone());
        match args.get("sort") {
            Some(serde_json::Value::Null) => order.sort = None,
            Some(v) => {
                let column = v.as_u64().filter(|c| (*c as usize) < columns).ok_or_else(|| format!("sort must be a column from 0 to {}", columns.saturating_sub(1)))?;
                order.sort = Some((column as u32, args.get("descending").and_then(serde_json::Value::as_bool) == Some(true)));
            }
            None => {}
        }
        if let Some(filter) = args.get("filter").and_then(serde_json::Value::as_str) {
            order.filter = filter.trim().to_owned();
            self.filter.update(cx, |input, cx| input.set_value(filter.to_owned(), window, cx));
            self._filter_wait = None;
        }
        if args.get("sort").is_some() || args.get("filter").is_some() {
            self.ask_order(order, cx);
        }
        let row = args.get("row").and_then(serde_json::Value::as_u64);
        let column = args.get("column").and_then(serde_json::Value::as_u64).map(|c| c as usize);
        if row.is_some() || column.is_some() {
            let at = self.cursor.unwrap_or(CellAt { row: 0, column: 0 });
            self.move_cursor(CellAt { row: row.unwrap_or(at.row), column: column.unwrap_or(at.column) }, false, cx);
        }
        let cursor = self.cursor.map(|c| serde_json::json!({ "row": c.row, "column": c.column }));
        Ok(serde_json::json!({
            "rows": self.shown_rows,
            "complete": self.facts.complete,
            "sort": self.order.sort.map(|(column, descending)| serde_json::json!({ "column": column, "descending": descending })),
            "filter": self.order.filter,
            "pending": self.pending.is_some(),
            "cursor": cursor,
            "shown": self.cursor.is_some_and(|c| self.pages.cell(c.row, c.column).is_some()),
        }))
    }

    /// A click on a header: ascending, then descending, then the file's order.
    fn sort_by(&mut self, column: usize, cx: &mut Context<Self>) {
        let mut order = self.pending.clone().unwrap_or_else(|| self.order.clone());
        order.sort = match order.sort {
            Some((c, false)) if c as usize == column => Some((c, true)),
            Some((c, true)) if c as usize == column => None,
            _ => Some((column as u32, false)),
        };
        self.ask_order(order, cx);
    }

    // ---- Geometry ----

    fn row_height() -> f32 {
        f32::from(z(ROW_HEIGHT))
    }

    fn column_width(&self, column: usize) -> f32 {
        if let Some(set) = self.resized.get(&column) {
            return f32::from(z(*set));
        }
        let chars = self.facts.widths.get(column).copied().unwrap_or(3).max(3) as f32;
        let header = self.facts.header.get(column).map_or(0, |h| h.chars().count()) as f32 + 2.0;
        let fitted = chars.max(header) * self.char_width.get() + f32::from(z(CELL_PAD)) * 2.0;
        fitted.clamp(f32::from(z(MIN_COLUMN)), f32::from(z(MAX_COLUMN)))
    }

    fn columns(&self) -> Columns {
        Columns::new((0..self.facts.widths.len()).map(|c| self.column_width(c)))
    }

    /// The row-number column's width: as many digits as the last row number has.
    fn gutter_width(&self) -> f32 {
        let digits = thousands(self.shown_rows.max(1)).len() as f32;
        digits * self.char_width.get() + f32::from(z(CELL_PAD)) * 2.0
    }

    /// The body's size: the canvas less the header row and the row numbers.
    fn body_size(&self) -> (f32, f32) {
        let size = self.viewport.get().size;
        (f32::from(size.width) - self.gutter_width(), f32::from(size.height) - Self::row_height())
    }

    fn max_scroll(&self, columns: &Columns) -> (f32, f64) {
        let (w, h) = self.body_size();
        (columns.max_scroll(w), grid::max_scroll_rows(self.shown_rows, Self::row_height(), h))
    }

    /// Scrolls to the grid point nearest `x`, `y`: the top row and the first column shown always start at the body's
    /// edge (Hayden, t-95me58qn).
    fn scroll_to(&mut self, x: f32, y: f64, cx: &mut Context<Self>) {
        let columns = self.columns();
        let (w, _) = self.body_size();
        let (max_x, max_y) = self.max_scroll(&columns);
        let x = columns.snap(x.clamp(0.0, max_x), w).clamp(0.0, max_x);
        let y = grid::snap_rows(y.clamp(0.0, max_y), Self::row_height()).clamp(0.0, max_y);
        self.wheel_rest = (0.0, 0.0);
        if (x, y) != (self.scroll_x, self.scroll_y) {
            self.scroll_x = x;
            self.scroll_y = y;
            self.whole = None;
            cx.notify();
        }
    }

    fn reveal(&mut self, at: CellAt, cx: &mut Context<Self>) {
        let columns = self.columns();
        let (w, h) = self.body_size();
        let rh = Self::row_height() as f64;
        let y = grid::reveal(self.scroll_y, h as f64, at.row as f64 * rh, (at.row + 1) as f64 * rh);
        let x = grid::reveal(self.scroll_x as f64, w as f64, columns.left(at.column) as f64, columns.right(at.column) as f64) as f32;
        // A move forward rounds up to the next grid line, so the cell it reveals shows whole at the far edge.
        let y = if y > self.scroll_y { (y / rh).ceil() * rh } else { y };
        let x = if x > self.scroll_x { columns.snap_forward(x, at.column) } else { x };
        self.scroll_to(x, y, cx);
    }

    /// What a point in the window hits.
    fn hit(&self, position: Point<Pixels>) -> Hit {
        let bounds = self.viewport.get();
        let x = f32::from(position.x - bounds.origin.x);
        let y = f32::from(position.y - bounds.origin.y);
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let bar = f32::from(z(SCROLLBAR));
        if x < 0.0 || y < 0.0 || x > w || y > h {
            return Hit::Outside;
        }
        let gutter = self.gutter_width();
        let header = Self::row_height();
        let columns = self.columns();
        let (max_x, max_y) = self.max_scroll(&columns);
        if max_y > 0.0 && x >= w - bar && y >= header {
            return Hit::ScrollY;
        }
        if max_x > 0.0 && y >= h - bar && x >= gutter {
            return Hit::ScrollX;
        }
        let cx_ = x - gutter + self.scroll_x;
        if y < header {
            if x < gutter {
                return Hit::Corner;
            }
            if let Some(column) = columns.edge_near(cx_, f32::from(z(EDGE_SLOP))) {
                return Hit::Edge(column);
            }
            return columns.at(cx_).map_or(Hit::Outside, Hit::Header);
        }
        let Some(row) = grid::row_at(self.scroll_y, y - header, Self::row_height(), self.shown_rows) else { return Hit::Outside };
        if x < gutter {
            return Hit::RowNumber(row);
        }
        match columns.at(cx_) {
            Some(column) => Hit::Cell(CellAt { row, column }),
            None => Hit::Outside,
        }
    }

    // ---- Selection and keys ----

    fn selection(&self) -> Option<(Range<u64>, Range<usize>)> {
        let (a, b) = (self.anchor?, self.cursor?);
        Some((a.row.min(b.row)..a.row.max(b.row) + 1, a.column.min(b.column)..a.column.max(b.column) + 1))
    }

    fn move_cursor(&mut self, to: CellAt, extend: bool, cx: &mut Context<Self>) {
        let columns = self.facts.widths.len();
        if self.shown_rows == 0 || columns == 0 {
            return;
        }
        let to = CellAt { row: to.row.min(self.shown_rows - 1), column: to.column.min(columns - 1) };
        self.cursor = Some(to);
        if !extend || self.anchor.is_none() {
            self.anchor = Some(to);
        }
        self.note = None;
        self.reveal(to, cx);
        self.whole = None;
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        let command = keys.modifiers.secondary(cx);
        let shift = keys.modifiers.shift;
        let at = self.cursor.unwrap_or(CellAt { row: 0, column: 0 });
        let page = ((self.body_size().1 / Self::row_height()).floor() as u64).max(1);
        let last_row = self.shown_rows.saturating_sub(1);
        let last_column = self.facts.widths.len().saturating_sub(1);
        let to = match (keys.key.as_str(), command) {
            ("c", true) => return self.copy(cx),
            ("a", true) => {
                self.anchor = Some(CellAt { row: 0, column: 0 });
                self.cursor = Some(CellAt { row: last_row, column: last_column });
                cx.notify();
                return cx.stop_propagation();
            }
            ("f", true) => {
                self.filter.update(cx, |input, cx| input.focus(window, cx));
                return cx.stop_propagation();
            }
            ("escape", false) => {
                if self.whole.take().is_none() {
                    self.anchor = self.cursor;
                }
                cx.notify();
                return cx.stop_propagation();
            }
            ("enter", false) => return self.open_whole(at, cx),
            ("up", false) => CellAt { row: at.row.saturating_sub(1), ..at },
            ("down", false) => CellAt { row: at.row + 1, ..at },
            ("left", false) => CellAt { column: at.column.saturating_sub(1), ..at },
            ("right", false) => CellAt { column: at.column + 1, ..at },
            ("up", true) => CellAt { row: 0, ..at },
            ("down", true) => CellAt { row: last_row, ..at },
            ("left", true) | ("home", false) => CellAt { column: 0, ..at },
            ("right", true) | ("end", false) => CellAt { column: last_column, ..at },
            ("home", true) => CellAt { row: 0, column: 0 },
            ("end", true) => CellAt { row: last_row, column: last_column },
            ("pageup", _) => CellAt { row: at.row.saturating_sub(page), ..at },
            ("pagedown", _) => CellAt { row: at.row + page, ..at },
            _ => return,
        };
        self.move_cursor(to, shift, cx);
        cx.stop_propagation();
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.note = None;
        self.whole = None;
        let hit = self.hit(event.position);
        let x = f32::from(event.position.x);
        let y = f32::from(event.position.y);
        match hit {
            Hit::Edge(column) if event.click_count >= 2 => {
                self.resized.remove(&column);
            }
            Hit::Edge(column) => self.drag = Some(Drag::Resize { column, from_x: x, from_width: self.column_width(column) }),
            Hit::Header(column) => self.sort_by(column, cx),
            Hit::Corner => {}
            Hit::RowNumber(row) => {
                let last_column = self.facts.widths.len().saturating_sub(1);
                if !(event.modifiers.shift && self.anchor.is_some()) {
                    self.anchor = Some(CellAt { row, column: 0 });
                }
                self.cursor = Some(CellAt { row, column: last_column });
                self.drag = Some(Drag::Select { rows: true });
            }
            Hit::Cell(at) if event.click_count >= 2 && self.shows_cut(at) => self.open_whole(at, cx),
            Hit::Cell(at) => {
                self.cursor = Some(at);
                if !(event.modifiers.shift && self.anchor.is_some()) {
                    self.anchor = Some(at);
                }
                self.drag = Some(Drag::Select { rows: false });
            }
            Hit::ScrollY => {
                let (thumb_top, thumb) = self.thumb_y();
                let grab = y - thumb_top;
                if (0.0..=thumb).contains(&grab) {
                    self.drag = Some(Drag::ThumbY { grab });
                } else {
                    self.drag = Some(Drag::ThumbY { grab: thumb / 2.0 });
                    self.drag_to(event.position, cx);
                }
            }
            Hit::ScrollX => {
                let (thumb_left, thumb) = self.thumb_x();
                let grab = x - thumb_left;
                if (0.0..=thumb).contains(&grab) {
                    self.drag = Some(Drag::ThumbX { grab });
                } else {
                    self.drag = Some(Drag::ThumbX { grab: thumb / 2.0 });
                    self.drag_to(event.position, cx);
                }
            }
            Hit::Outside => {}
        }
        cx.notify();
    }

    /// The vertical thumb's top (window y) and length.
    fn thumb_y(&self) -> (f32, f32) {
        let bounds = self.viewport.get();
        let header = Self::row_height();
        let track = f32::from(bounds.size.height) - header;
        let content = self.shown_rows as f64 * Self::row_height() as f64;
        let (_, max_y) = self.max_scroll(&self.columns());
        paint::thumb(track, content, max_y, self.scroll_y, f32::from(z(SCROLLBAR)) * 3.0, f32::from(bounds.origin.y) + header)
    }

    /// The horizontal thumb's left (window x) and length.
    fn thumb_x(&self) -> (f32, f32) {
        let bounds = self.viewport.get();
        let gutter = self.gutter_width();
        let track = f32::from(bounds.size.width) - gutter;
        let columns = self.columns();
        let (max_x, _) = self.max_scroll(&columns);
        paint::thumb(track, columns.width() as f64, max_x as f64, self.scroll_x as f64, f32::from(z(SCROLLBAR)) * 3.0, f32::from(bounds.origin.x) + gutter)
    }

    /// Follows the pointer while a drag is on; the canvas sends every move from the window's capture phase.
    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else { return };
        match *drag {
            Drag::Resize { column, from_x, from_width } => {
                let width = (from_width + f32::from(position.x) - from_x).max(f32::from(z(MIN_COLUMN)));
                self.resized.insert(column, width / crate::settings::zoom());
                cx.notify();
            }
            Drag::ThumbY { grab } => {
                let bounds = self.viewport.get();
                let header = Self::row_height();
                let (_, thumb) = self.thumb_y();
                let track = f32::from(bounds.size.height) - header - thumb;
                let share = ((f32::from(position.y) - f32::from(bounds.origin.y) - header - grab) / track.max(1.0)).clamp(0.0, 1.0);
                let (_, max_y) = self.max_scroll(&self.columns());
                self.scroll_to(self.scroll_x, share as f64 * max_y, cx);
            }
            Drag::ThumbX { grab } => {
                let bounds = self.viewport.get();
                let gutter = self.gutter_width();
                let (_, thumb) = self.thumb_x();
                let track = f32::from(bounds.size.width) - gutter - thumb;
                let share = ((f32::from(position.x) - f32::from(bounds.origin.x) - gutter - grab) / track.max(1.0)).clamp(0.0, 1.0);
                let (max_x, _) = self.max_scroll(&self.columns());
                self.scroll_to(share * max_x, self.scroll_y, cx);
            }
            Drag::Select { rows } => {
                let bounds = self.viewport.get();
                // A drag past the body's edge scrolls the table along.
                let inside = Point { x: position.x.clamp(bounds.left(), bounds.right() - px(1.0)), y: position.y.clamp(bounds.top() + z(ROW_HEIGHT), bounds.bottom() - px(1.0)) };
                let last = self.facts.widths.len().saturating_sub(1);
                match self.hit(inside) {
                    Hit::Cell(at) if rows => self.move_cursor(CellAt { column: last, ..at }, true, cx),
                    Hit::Cell(at) => self.move_cursor(at, true, cx),
                    Hit::RowNumber(row) => {
                        let column = if rows { last } else { self.cursor.map_or(0, |c| c.column) };
                        self.move_cursor(CellAt { row, column }, true, cx);
                    }
                    _ => {}
                }
            }
        }
    }

    fn drag_end(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.drag.take() {
            if matches!(drag, Drag::Resize { .. }) {
                // A column resized left of the view moves the edges under it: line the view up again.
                self.scroll_to(self.scroll_x, self.scroll_y, cx);
            }
            cx.notify();
        }
    }

    /// A wheel or trackpad scroll moves an exact offset and shows the grid point nearest it; the part between carries to
    /// the next event, so slow trackpad motion adds up and momentum keeps its own pace in whole rows. Snapping on each
    /// event, not when the scroll ends, needs no timer: macOS sends momentum after the gesture's Ended phase, with no
    /// end of its own.
    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(z(ROW_HEIGHT));
        let (mut dx, mut dy) = (f32::from(delta.x), f32::from(delta.y));
        // A mouse wheel has no sideways axis: shift turns it.
        if event.modifiers.shift && dx == 0.0 {
            (dx, dy) = (dy, 0.0);
        }
        let (rest_x, rest_y) = self.wheel_rest;
        let x = self.scroll_x + rest_x - dx;
        let y = self.scroll_y + rest_y - dy as f64;
        self.scroll_to(x, y, cx);
        let (max_x, max_y) = self.max_scroll(&self.columns());
        self.wheel_rest = (x.clamp(0.0, max_x) - self.scroll_x, y.clamp(0.0, max_y) - self.scroll_y);
        cx.stop_propagation();
    }

    // ---- Whole cells and copy ----

    /// Whether the cell at `at` does not show whole: cut by the daemon, holding line breaks, or wider than its column.
    fn shows_cut(&self, at: CellAt) -> bool {
        let Some(cell) = self.pages.cell(at.row, at.column) else { return true };
        let room = self.column_width(at.column) - f32::from(z(CELL_PAD)) * 2.0;
        cell.cut || cell.text.contains('\u{21B5}') || cell.text.chars().count() as f32 * self.char_width.get() > room
    }

    /// Closes the full-cell view once the selection is no longer its cell, or its cell left the screen: it must never
    /// show one cell's text beside another selected one.
    fn close_stale_whole(&mut self, rows: &Range<u64>, columns: &Range<usize>) {
        let Some(at) = self.whole.as_ref().map(|w| w.at) else { return };
        let selected = self.cursor == Some(at) && self.anchor == Some(at);
        if !selected || !rows.contains(&at.row) || !columns.contains(&at.column) {
            self.whole = None;
        }
    }

    fn open_whole(&mut self, at: CellAt, cx: &mut Context<Self>) {
        if self.shown_rows == 0 || self.facts.widths.is_empty() {
            return;
        }
        self.cursor = Some(at);
        self.anchor = Some(at);
        let file_row = self.pages.row(at.row, at.column).map(|r| r.row);
        self.whole = Some(Whole { at, file_row, text: None });
        let ask = Ask { from: at.row, count: 1, column: at.column as u32, columns: 1, cell_limit: Some(WHOLE_CELL), order: self.order.clone() };
        let (backend, project, path, generation) = (self.backend.clone(), self.project.clone(), self.path.clone(), self.generation);
        let fetch = crate::daemon::spawn_calls(cx.background_executor(), move || backend.table(&project, &path, &ask));
        cx.spawn(async move |this, cx| {
            let reply = fetch.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                if let Some(whole) = this.whole.as_mut().filter(|w| w.at == at) {
                    whole.text = Some(match reply {
                        Ok(reply) => {
                            let row = reply.window.into_iter().next();
                            whole.file_row = row.as_ref().map(|r| r.row).or(whole.file_row);
                            Ok(row.and_then(|r| r.cells.into_iter().next()).unwrap_or_default().into())
                        }
                        Err(e) => Err(e.message().to_owned().into()),
                    });
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
        cx.stop_propagation();
    }

    /// Copies the selection: one cell as its text, more as tab-separated rows, read whole from the daemon.
    fn copy(&mut self, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some((rows, columns)) = self.selection() else { return };
        let total = rows.end - rows.start;
        let rows = rows.start..rows.start + total.min(COPY_ROWS);
        let columns = columns.start..columns.end.min(columns.start + MAX_COPY_COLUMNS);
        let (backend, project, path, order) = (self.backend.clone(), self.project.clone(), self.path.clone(), self.order.clone());
        let single = rows.end - rows.start == 1 && columns.len() == 1;
        self.note = Some("Copying...".into());
        cx.notify();
        let read = crate::daemon::spawn_calls(cx.background_executor(), move || copy_text(&*backend, &project, &path, &order, rows, columns, single));
        cx.spawn(async move |this, cx| {
            let text = read.await;
            this.update(cx, |this, cx| {
                match text {
                    Ok((text, copied)) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        this.note = Some(match (copied < total, copied) {
                            (true, _) => format!("Copied the first {} of {} rows", thousands(copied), thousands(total)).into(),
                            (false, 1) => "Copied".into(),
                            (false, n) => format!("Copied {} rows", thousands(n)).into(),
                        });
                    }
                    Err(e) => this.note = Some(format!("Couldn't copy: {}", e.message()).into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// The most columns a copy takes: what one call answers.
const MAX_COPY_COLUMNS: usize = 500;

/// The selection as text, and how many rows it holds: it stops after `COPY_BYTES`.
fn copy_text(backend: &dyn Backend, project: &str, path: &str, order: &Order, rows: Range<u64>, columns: Range<usize>, single: bool) -> Result<(String, u64), ReadError> {
    let mut out = String::new();
    let mut from = rows.start;
    while from < rows.end && out.len() < COPY_BYTES {
        let count = (rows.end - from).min(1000) as u32;
        let ask = Ask { from, count, column: columns.start as u32, columns: columns.len() as u32, cell_limit: Some(WHOLE_CELL), order: order.clone() };
        let reply = backend.table(project, path, &ask)?;
        if reply.window.is_empty() {
            break;
        }
        for row in &reply.window {
            if single {
                return Ok((row.cells.first().cloned().unwrap_or_default(), 1));
            }
            let cells: Vec<String> = (0..columns.len()).map(|i| tsv_cell(row.cells.get(i).map_or("", String::as_str))).collect();
            out.push_str(&cells.join("\t"));
            out.push('\n');
        }
        from += reply.window.len() as u64;
    }
    Ok((out, from - rows.start))
}

/// A cell for tab-separated text: quoted when it holds a tab, a line break or a quote, as spreadsheets read it.
fn tsv_cell(text: &str) -> String {
    if text.contains(['\t', '\n', '\r', '"']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text.to_owned() }
}

/// A count with thin groups of three: 1,234,567.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(d);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Outside,
    Corner,
    Header(usize),
    /// The right edge of a header: a drag there resizes the column.
    Edge(usize),
    RowNumber(u64),
    Cell(CellAt),
    ScrollY,
    ScrollX,
}

impl Focusable for TableView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TableView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let started = std::time::Instant::now();
        let columns = self.columns();
        let (max_x, max_y) = self.max_scroll(&columns);
        self.scroll_x = self.scroll_x.clamp(0.0, max_x);
        self.scroll_y = self.scroll_y.clamp(0.0, max_y);
        let (body_w, body_h) = self.body_size();
        let rows = grid::shown_rows(self.scroll_y, body_h, Self::row_height(), self.shown_rows);
        let shown_columns = columns.shown(self.scroll_x, body_w);
        self.close_stale_whole(&rows, &shown_columns);
        self.fetch_shown(rows.clone(), shown_columns.clone(), cx);
        let frame = paint::Frame::new(self, &columns, rows, shown_columns, window, cx);
        let this = cx.entity().downgrade();
        let dragging = self.drag.is_some();
        let resize_cursor = matches!(self.drag, Some(Drag::Resize { .. }));
        let whole = self.whole.as_ref().map(|w| self.render_whole(w, &columns, window, cx));
        let error = self.error.clone();
        crate::bench::table_render(started.elapsed());
        div()
            .id("drive-table")
            .debug_selector(|| "drive-table".into())
            .key_context("DriveTable")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .relative()
            .size_full()
            .overflow_hidden()
            .text_size(z(tokens::text::BODY))
            .on_scroll(cx.listener(Self::wheel))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .when(resize_cursor, |d| d.cursor(CursorStyle::ResizeLeftRight))
            .child(paint::canvas_for(frame, self.viewport.clone(), self.char_width.clone(), this, dragging))
            .children(whole)
            .when_some(error, |d, error| {
                let machine = self.project.split('/').next().unwrap_or_default().to_owned();
                d.child(div().absolute().bottom_0().left_0().right_0().children(ui::connection_strip::strip("drive-table-error", vec![ui::connection_strip::line(&machine, &error)])))
            })
    }
}

impl TableView {
    /// The full-cell view: the cell's whole text in a box over the table, beside the cell, scrolled inside.
    fn render_whole(&self, whole: &Whole, columns: &Columns, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let bounds = self.viewport.get();
        let gutter = self.gutter_width();
        let header = Self::row_height();
        let left = (gutter + columns.left(whole.at.column) - self.scroll_x).max(gutter);
        let top = (header as f64 + (whole.at.row + 1) as f64 * Self::row_height() as f64 - self.scroll_y) as f32;
        let (width, height) = (f32::from(z(480.0)), f32::from(z(320.0)));
        let left = left.min(f32::from(bounds.size.width) - width - f32::from(z(8.0))).max(0.0);
        let top = if top + height > f32::from(bounds.size.height) { (top - Self::row_height() - height).max(0.0) } else { top };
        let name = self.facts.header.get(whole.at.column).cloned().unwrap_or_default();
        let body: AnyElement = match &whole.text {
            None => div().text_color(c("dim")).child(ui::load::LOADING).into_any_element(),
            Some(Err(e)) => div().text_color(ui::danger()).child(e.clone()).into_any_element(),
            Some(Ok(text)) => div().whitespace_normal().text_color(c("foreground")).child(text.clone()).into_any_element(),
        };
        let copy = match &whole.text {
            Some(Ok(text)) => Some(ui::copy_button::copy_button("drive-table-whole-copy", text.clone(), window, cx)),
            _ => None,
        };
        div()
            .id("drive-table-whole")
            .debug_selector(|| "drive-table-whole".into())
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .max_h(px(height))
            .flex()
            .flex_col()
            .rounded(z(tokens::radius::XL))
            .border_1()
            .border_color(c("panel_border"))
            .bg(c("popover"))
            .shadow_lg()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // Any press outside the box closes it, also on a part of the page that takes no keyboard focus.
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                if this.whole.take().is_some() {
                    cx.notify();
                }
            }))
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(z(8.0))
                    .px(z(12.0))
                    .h(z(tokens::size::MENU_ROW))
                    .border_b_1()
                    .border_color(c("border"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(z(tokens::text::DETAIL))
                            .text_color(c("muted"))
                            .child(format!("{name} \u{b7} row {}", whole.file_row.map_or_else(|| "...".to_owned(), |r| thousands(r + 1)))),
                    )
                    .children(copy),
            )
            .child(div().id("drive-table-whole-text").flex_1().min_h_0().overflow_y_scroll().p(z(12.0)).child(body))
            .into_any_element()
    }
}
