use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};

use super::data::{Ask, Reply, Row};
use super::pages::PAGE_ROWS;
use super::{POLL, TableView, first_ask};
use crate::drive_view::data::{Backend, Document, Entry, FileBytes, FileError, Moved, Projects, ReadError, WriteError};

/// A table of `rows` by `columns` cells named `r<row>c<column>`. Its index completes after `complete_after` answers,
/// and a sort by column 0 descending reverses it.
struct Grid {
    rows: u64,
    columns: usize,
    asked: Mutex<Vec<Ask>>,
    answers: AtomicU64,
    complete_after: u64,
    /// Views answer not ready while this is set, as when the daemon dropped one.
    views_lost: std::sync::atomic::AtomicBool,
}

impl Grid {
    fn new(rows: u64, columns: usize) -> Arc<Grid> {
        Arc::new(Grid { rows, columns, asked: Mutex::default(), answers: AtomicU64::new(0), complete_after: 0, views_lost: Default::default() })
    }

    fn asked(&self) -> Vec<Ask> {
        self.asked.lock().unwrap().clone()
    }
}

impl Backend for Grid {
    fn table(&self, _: &str, _: &str, ask: &Ask) -> Result<Reply, ReadError> {
        self.asked.lock().unwrap().push(ask.clone());
        let answered = self.answers.fetch_add(1, Ordering::SeqCst) + 1;
        let complete = answered > self.complete_after;
        let rows = if complete { self.rows } else { self.rows / 10 };
        let descending = ask.order.sort == Some((0, true));
        let lost = self.views_lost.load(Ordering::SeqCst);
        let view = (!ask.order.is_file_order()).then_some((rows, complete && !lost));
        let shown = if lost && !ask.order.is_file_order() { 0..0 } else { ask.from..(ask.from + ask.count as u64).min(rows) };
        let window = shown
            .map(|i| {
                let row = if descending { rows - 1 - i } else { i };
                let columns = ask.column as usize..(ask.column + ask.columns).min(self.columns as u32) as usize;
                // Column 3 holds long text, cut unless the ask reads cells whole.
                let whole = ask.cell_limit.is_some_and(|l| l > 1000);
                let cells: Vec<String> = columns.clone().map(|c| if c == 3 && !whole { format!("r{row}c{c} long") } else { format!("r{row}c{c}") }).collect();
                let cut = columns.enumerate().filter(|(_, c)| *c == 3 && !whole).map(|(i, _)| i as u32).collect();
                Row { row, cells, cut }
            })
            .collect();
        Ok(Reply {
            modified: "2026-12-11T00:00:00Z".into(),
            size: 1000,
            delimiter: "comma".into(),
            header: (0..self.columns).map(|c| format!("col{c}")).collect(),
            widths: vec![6; self.columns],
            rows,
            complete,
            indexed: if complete { 1000 } else { 100 },
            view: match view {
                Some((_, false)) => Some((0, false)),
                other => other,
            },
            window,
        })
    }

    fn projects(&self) -> Result<Projects, String> {
        Ok(Projects::default())
    }
    fn list(&self, _: &str) -> Result<Vec<Entry>, String> {
        Ok(vec![])
    }
    fn read(&self, _: &str, path: &str) -> Result<Document, ReadError> {
        Err(ReadError::Other(path.into()))
    }
    fn file(&self, _: &str, path: &str) -> Result<FileBytes, FileError> {
        Err(FileError::NotFound(path.into()))
    }
    fn mkdir(&self, _: &str, _: &str) -> Result<Vec<String>, WriteError> {
        unreachable!()
    }
    fn move_to(&self, _: &str, _: &str, _: &str, _: bool) -> Result<Moved, WriteError> {
        unreachable!()
    }
    fn delete(&self, _: &str, _: &str) -> Result<(), WriteError> {
        unreachable!()
    }
}

fn open(grid: Arc<Grid>, cx: &mut TestAppContext) -> (gpui::Entity<TableView>, &mut VisualTestContext) {
    let first = grid.table("local/drive/shared", "t.csv", &first_ask()).unwrap();
    let backend: Arc<dyn Backend> = grid;
    let (view, cx) = cx.add_window_view(|window, cx| TableView::new(backend, "local/drive/shared".into(), "t.csv".into(), first, window, cx));
    draw(cx);
    (view, cx)
}

/// Two frames: the first measures the canvas, the second draws what it shows.
fn draw(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }
}

fn shown_cell(view: &gpui::Entity<TableView>, cx: &mut VisualTestContext, row: u64, column: usize) -> Option<String> {
    view.read_with(cx, |v, _| v.pages.cell(row, column).map(|c| c.text.to_string()))
}

#[gpui::test]
fn the_first_answer_paints_the_first_screen_and_a_far_scroll_asks_only_for_what_it_shows(cx: &mut TestAppContext) {
    let grid = Grid::new(10_000_000, 8);
    let (view, cx) = open(grid.clone(), cx);
    assert_eq!(shown_cell(&view, cx, 0, 0).as_deref(), Some("r0c0"));
    let before = grid.asked().len();
    view.update(cx, |v, cx| {
        let y = 9_999_000.0 * TableView::row_height() as f64;
        v.scroll_to(0.0, y, cx);
    });
    draw(cx);
    let asked: Vec<u64> = grid.asked()[before..].iter().map(|a| a.from).collect();
    assert!(asked.iter().all(|from| (9_998_900..=9_999_200).contains(from)), "only the pages around row 9,999,000: {asked:?}");
    assert_eq!(shown_cell(&view, cx, 9_999_000, 1).as_deref(), Some("r9999000c1"));
    assert!(view.read_with(cx, |v, _| v.status().contains("10,000,000 rows")));
}

#[gpui::test]
fn keys_move_and_extend_the_selection_and_a_copy_takes_tab_separated_rows(cx: &mut TestAppContext) {
    let grid = Grid::new(500, 4);
    let (view, cx) = open(grid, cx);
    let focus = view.read_with(cx, |v, _| v.focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("down right shift-right shift-down");
    let selection = view.read_with(cx, |v, _| v.selection());
    assert_eq!(selection, Some((1..3, 1..3)));
    cx.simulate_keystrokes("secondary-c");
    cx.run_until_parked();
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some("r1c1\tr1c2\nr2c1\tr2c2\n"));
    cx.simulate_keystrokes("secondary-down");
    assert_eq!(view.read_with(cx, |v, _| v.cursor.map(|c| (c.row, c.column))), Some((499, 2)), "to the last row, keeping the column");
    cx.simulate_keystrokes("end");
    assert_eq!(view.read_with(cx, |v, _| v.cursor.map(|c| c.column)), Some(3));
}

#[gpui::test]
fn a_header_click_sorts_once_the_view_is_built_and_keeps_the_old_order_until_then(cx: &mut TestAppContext) {
    let grid = Arc::new(Grid { rows: 300, columns: 3, asked: Mutex::default(), answers: AtomicU64::new(0), complete_after: 0, views_lost: Default::default() });
    let (view, cx) = open(grid.clone(), cx);
    view.update(cx, |v, cx| {
        v.sort_by(0, cx);
        v.sort_by(0, cx);
    });
    assert_eq!(view.read_with(cx, |v, _| (v.order.sort, v.pending.as_ref().and_then(|p| p.sort))), (None, Some((0, true))), "descending is asked, the file order still shows");
    cx.executor().advance_clock(POLL);
    draw(cx);
    assert_eq!(view.read_with(cx, |v, _| v.order.sort), Some((0, true)));
    assert_eq!(shown_cell(&view, cx, 0, 0).as_deref(), Some("r299c0"), "the view's first row is the file's last");
    assert!(grid.asked().iter().any(|a| a.order.sort == Some((0, true)) && a.count == PAGE_ROWS as u32));
}

#[gpui::test]
fn the_index_is_asked_again_until_it_completes(cx: &mut TestAppContext) {
    let grid = Arc::new(Grid { rows: 5000, columns: 2, asked: Mutex::default(), answers: AtomicU64::new(0), complete_after: 2, views_lost: Default::default() });
    let (view, cx) = open(grid, cx);
    assert!(view.read_with(cx, |v, _| v.status().starts_with("Reading...")));
    for _ in 0..3 {
        cx.executor().advance_clock(POLL);
        cx.run_until_parked();
    }
    assert_eq!(view.read_with(cx, |v, _| (v.shown_rows, v.facts.complete, v._poll.is_none())), (5000, true, true));
}

#[gpui::test]
fn a_drag_on_a_header_edge_resizes_its_column_and_a_double_click_resets_it(cx: &mut TestAppContext) {
    let (view, cx) = open(Grid::new(50, 3), cx);
    let (origin, edge, width) = view.read_with(cx, |v, _| (v.viewport.get().origin, v.gutter_width() + v.columns().right(0), v.column_width(0)));
    let at = point(origin.x + px(edge), origin.y + px(TableView::row_height() / 2.0));
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    draw(cx);
    cx.simulate_mouse_move(point(at.x + px(80.0), at.y), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(point(at.x + px(80.0), at.y), MouseButton::Left, Modifiers::none());
    draw(cx);
    let resized = view.read_with(cx, |v, _| v.column_width(0));
    assert!((resized - width - 80.0).abs() < 1.0, "{width} -> {resized}");
    let at = point(at.x + px(80.0), at.y);
    cx.simulate_click(at, Modifiers::none());
    cx.simulate_event(gpui::MouseDownEvent { button: MouseButton::Left, position: at, modifiers: Modifiers::none(), click_count: 2, first_mouse: false });
    cx.simulate_event(gpui::MouseUpEvent { button: MouseButton::Left, position: at, modifiers: Modifiers::none(), click_count: 2 });
    assert_eq!(view.read_with(cx, |v, _| v.column_width(0)), width);
}

#[test]
fn counts_read_in_groups_of_three() {
    assert_eq!([super::thousands(0), super::thousands(999), super::thousands(1000), super::thousands(10_000_000)], ["0", "999", "1,000", "10,000,000"]);
    assert_eq!(super::tsv_cell("a\tb"), "\"a\tb\"");
    assert_eq!(super::tsv_cell("say \"hi\""), "\"say \"\"hi\"\"\"");
    assert_eq!(super::tsv_cell("plain"), "plain");
}

#[gpui::test]
fn table_show_moves_the_cursor_and_asks_for_a_sort_and_a_filter(cx: &mut TestAppContext) {
    let grid = Grid::new(10_000, 4);
    let (view, cx) = open(grid.clone(), cx);
    let reply = view.update_in(cx, |v, window, cx| v.show(&serde_json::json!({ "row": 9_000, "column": 2, "sort": 0, "descending": true, "filter": "r9" }), window, cx)).unwrap();
    assert_eq!(reply["cursor"], serde_json::json!({ "row": 9_000, "column": 2 }));
    assert_eq!(reply["pending"], true);
    draw(cx);
    assert_eq!(shown_cell(&view, cx, 9_000, 2).as_deref(), Some("r9000c2"), "the cursor's row is on screen");
    cx.executor().advance_clock(POLL);
    cx.run_until_parked();
    let asked = grid.asked();
    assert!(asked.iter().any(|a| a.order.sort == Some((0, true)) && a.order.filter == "r9"));
    let bad = view.update_in(cx, |v, window, cx| v.show(&serde_json::json!({ "sort": 4 }), window, cx));
    assert_eq!(bad.unwrap_err(), "sort must be a column from 0 to 3");
}

#[gpui::test]
fn asking_again_for_the_order_being_built_keeps_the_poll_on_time(cx: &mut TestAppContext) {
    let grid = Grid::new(300, 3);
    let (view, cx) = open(grid, cx);
    let sort = serde_json::json!({ "sort": 0, "descending": true });
    view.update_in(cx, |v, window, cx| v.show(&sort, window, cx)).unwrap();
    for _ in 0..4 {
        cx.executor().advance_clock(POLL / 2);
        view.update_in(cx, |v, window, cx| v.show(&sort, window, cx)).unwrap();
        view.update_in(cx, |v, window, cx| v.show(&serde_json::json!({}), window, cx)).unwrap();
    }
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| (v.order.sort, v.pending.is_none())), (Some((0, true)), true));
}

#[gpui::test]
fn a_shown_view_the_daemon_dropped_is_built_again_at_the_polls_pace(cx: &mut TestAppContext) {
    let grid = Grid::new(3000, 3);
    let (view, cx) = open(grid.clone(), cx);
    view.update_in(cx, |v, window, cx| v.show(&serde_json::json!({ "sort": 0, "descending": true }), window, cx)).unwrap();
    cx.executor().advance_clock(POLL);
    draw(cx);
    assert_eq!(view.read_with(cx, |v, _| v.order.sort), Some((0, true)));
    grid.views_lost.store(true, Ordering::SeqCst);
    view.update(cx, |v, cx| {
        let far = 2000.0 * TableView::row_height() as f64;
        v.scroll_to(0.0, far, cx);
    });
    draw(cx);
    let asked = grid.asked().len();
    for _ in 0..5 {
        draw(cx);
    }
    assert!(grid.asked().len() <= asked + 1, "no page asks while the view is rebuilt: {} more", grid.asked().len() - asked);
    grid.views_lost.store(false, Ordering::SeqCst);
    cx.executor().advance_clock(POLL);
    draw(cx);
    assert_eq!(shown_cell(&view, cx, 2000, 0).as_deref(), Some("r999c0"), "the rebuilt view shows");
}

fn whole_of(view: &gpui::Entity<TableView>, cx: &mut VisualTestContext) -> Option<(u64, usize, Option<u64>, Option<String>)> {
    view.read_with(cx, |v, _| v.whole.as_ref().map(|w| (w.at.row, w.at.column, w.file_row, w.text.as_ref().and_then(|t| t.as_ref().ok()).map(|t| t.to_string()))))
}

fn press(view: &gpui::Entity<TableView>, cx: &mut VisualTestContext, keys: &str) {
    let focus = view.read_with(cx, |v, _| v.focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes(keys);
    draw(cx);
}

#[gpui::test]
fn the_full_cell_view_shows_the_selected_cell_and_esc_or_an_arrow_closes_it(cx: &mut TestAppContext) {
    let (view, cx) = open(Grid::new(500, 4), cx);
    view.update_in(cx, |v, window, cx| v.show(&serde_json::json!({ "row": 30, "column": 1 }), window, cx)).unwrap();
    press(&view, cx, "enter");
    assert_eq!(whole_of(&view, cx), Some((30, 1, Some(30), Some("r30c1".into()))), "it reads the selected cell");
    press(&view, cx, "escape");
    assert_eq!(whole_of(&view, cx), None, "Esc closes it");
    assert_eq!(view.read_with(cx, |v, _| v.cursor.map(|c| c.row)), Some(30), "and keeps the selection");
    for key in ["down", "up", "left", "right", "shift-down", "pagedown", "secondary-down", "home"] {
        press(&view, cx, "enter");
        assert!(whole_of(&view, cx).is_some(), "Enter opens it again before {key}");
        press(&view, cx, key);
        assert_eq!(whole_of(&view, cx), None, "{key} closes it");
    }
}

#[gpui::test]
fn the_full_cell_view_closes_on_a_click_on_another_cell_a_scroll_or_a_click_outside(cx: &mut TestAppContext) {
    let (view, cx) = open(Grid::new(500, 4), cx);
    view.update_in(cx, |v, window, cx| v.show(&serde_json::json!({ "row": 2, "column": 0 }), window, cx)).unwrap();
    press(&view, cx, "enter");
    assert!(whole_of(&view, cx).is_some());
    let origin = view.read_with(cx, |v, _| v.viewport.get().origin);
    let (gutter, columns) = view.read_with(cx, |v, _| (v.gutter_width(), v.columns()));
    let h = TableView::row_height();
    let another = point(origin.x + px(gutter + columns.left(2) + 5.0), origin.y + px(h * 1.5));
    cx.simulate_click(another, Modifiers::none());
    draw(cx);
    assert_eq!(whole_of(&view, cx), None, "a click on another cell closes it");
    assert_eq!(view.read_with(cx, |v, _| v.cursor.map(|c| (c.row, c.column))), Some((0, 2)), "and selects that cell");

    press(&view, cx, "enter");
    assert!(whole_of(&view, cx).is_some());
    cx.simulate_event(gpui::ScrollEvent { position: another, delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-3.0 * h))), ..Default::default() });
    draw(cx);
    assert_eq!(whole_of(&view, cx), None, "a scroll closes it");
}

/// The table beside a plain strip, as Drive's tree sits beside a document: a press there takes no focus.
struct Beside {
    table: gpui::Entity<TableView>,
}

impl gpui::Render for Beside {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, ParentElement, Styled};
        gpui::div().flex().size_full().child(gpui::div().id("strip").w(px(120.0)).h_full()).child(gpui::div().flex_1().h_full().child(self.table.clone()))
    }
}

#[gpui::test]
fn a_press_outside_the_table_closes_the_full_cell_view(cx: &mut TestAppContext) {
    let grid = Grid::new(500, 4);
    let first = grid.table("local/drive/shared", "t.csv", &first_ask()).unwrap();
    let backend: Arc<dyn Backend> = grid;
    let (host, cx) = cx.add_window_view(|window, cx| Beside { table: gpui::AppContext::new(cx, |cx| TableView::new(backend, "local/drive/shared".into(), "t.csv".into(), first, window, cx)) });
    let view = host.read_with(cx, |h, _| h.table.clone());
    draw(cx);
    view.update_in(cx, |v, window, cx| v.show(&serde_json::json!({ "row": 3, "column": 0 }), window, cx)).unwrap();
    draw(cx);
    press(&view, cx, "enter");
    assert!(whole_of(&view, cx).is_some());
    cx.simulate_click(point(px(40.0), px(200.0)), Modifiers::none());
    draw(cx);
    assert_eq!(whole_of(&view, cx), None, "a press on the strip beside the table closes it");
}

#[gpui::test]
fn in_a_sorted_view_the_full_cell_view_reads_the_shown_row_and_names_its_file_row(cx: &mut TestAppContext) {
    let (view, cx) = open(Grid::new(300, 4), cx);
    view.update_in(cx, |v, window, cx| v.show(&serde_json::json!({ "sort": 0, "descending": true }), window, cx)).unwrap();
    cx.executor().advance_clock(POLL);
    draw(cx);
    view.update_in(cx, |v, window, cx| v.show(&serde_json::json!({ "row": 2, "column": 1 }), window, cx)).unwrap();
    draw(cx);
    press(&view, cx, "enter");
    assert_eq!(whole_of(&view, cx), Some((2, 1, Some(297), Some("r297c1".into()))));
}

#[gpui::test]
fn a_double_click_opens_the_full_cell_view_only_for_a_cell_that_does_not_show_whole(cx: &mut TestAppContext) {
    let (view, cx) = open(Grid::new(50, 4), cx);
    let origin = view.read_with(cx, |v, _| v.viewport.get().origin);
    let (gutter, columns) = view.read_with(cx, |v, _| (v.gutter_width(), v.columns()));
    let h = TableView::row_height();
    let double = |cx: &mut VisualTestContext, column: usize| {
        let at = point(origin.x + px(gutter + columns.left(column) + 5.0), origin.y + px(h * 2.5));
        cx.simulate_click(at, Modifiers::none());
        cx.simulate_event(gpui::MouseDownEvent { button: MouseButton::Left, position: at, modifiers: Modifiers::none(), click_count: 2, first_mouse: false });
        cx.simulate_event(gpui::MouseUpEvent { button: MouseButton::Left, position: at, modifiers: Modifiers::none(), click_count: 2 });
        draw(cx);
    };
    double(cx, 1);
    assert_eq!(whole_of(&view, cx), None, "a short value that fits its cell opens nothing");
    double(cx, 3);
    assert_eq!(whole_of(&view, cx), Some((1, 3, Some(1), Some("r1c3".into()))), "a cut cell opens, read whole");
}

fn scroll_wheel(view: &gpui::Entity<TableView>, cx: &mut VisualTestContext, delta: gpui::ScrollDelta, shift: bool) {
    let origin = view.read_with(cx, |v, _| v.viewport.get().origin);
    let modifiers = Modifiers { shift, ..Modifiers::none() };
    cx.simulate_event(gpui::ScrollEvent { position: point(origin.x + px(200.0), origin.y + px(200.0)), delta, modifiers, ..Default::default() });
    draw(cx);
}

fn on_grid(view: &gpui::Entity<TableView>, cx: &mut VisualTestContext) -> (f64, f32, bool, bool) {
    view.read_with(cx, |v, _| {
        let rh = TableView::row_height() as f64;
        let columns = v.columns();
        let x_on_edge = (0..=columns.len()).any(|c| columns.left(c) == v.scroll_x);
        (v.scroll_y, v.scroll_x, v.scroll_y % rh == 0.0, x_on_edge)
    })
}

#[gpui::test]
fn trackpad_motion_adds_up_and_the_table_shows_whole_rows(cx: &mut TestAppContext) {
    let (view, cx) = open(Grid::new(5000, 30), cx);
    let rh = TableView::row_height() as f64;
    for _ in 0..10 {
        scroll_wheel(&view, cx, gpui::ScrollDelta::Pixels(point(px(0.0), px(-(rh as f32) / 4.0))), false);
        let (_, _, rows, _) = on_grid(&view, cx);
        assert!(rows, "every step shows whole rows");
    }
    let (y, _, _, _) = on_grid(&view, cx);
    assert_eq!(y, super::grid::snap_rows(2.5 * rh, rh as f32), "ten quarter rows add up to the nearest whole row");
    scroll_wheel(&view, cx, gpui::ScrollDelta::Lines(point(0.0, -3.0)), false);
    assert_eq!(on_grid(&view, cx).0, y + 3.0 * rh, "a wheel notch of three lines moves three rows");
    for _ in 0..8 {
        scroll_wheel(&view, cx, gpui::ScrollDelta::Pixels(point(px(-37.0), px(0.0))), false);
        assert!(on_grid(&view, cx).3, "the first column shown starts at the body's left");
    }
    assert!(on_grid(&view, cx).1 > 0.0, "sideways motion reached the next column");
    scroll_wheel(&view, cx, gpui::ScrollDelta::Lines(point(0.0, -1.0)), true);
    assert!(on_grid(&view, cx).3, "shift turns the wheel sideways, onto a column edge");
}

#[gpui::test]
fn the_end_of_the_table_keeps_the_top_row_and_first_column_whole(cx: &mut TestAppContext) {
    let (view, cx) = open(Grid::new(5000, 30), cx);
    press(&view, cx, "secondary-down secondary-right");
    let (y, _, rows, columns) = on_grid(&view, cx);
    assert!(rows && columns, "the far corner sits on the grid");
    let (max_x, max_y) = view.read_with(cx, |v, _| v.max_scroll(&v.columns()));
    assert_eq!(y, max_y);
    assert_eq!(on_grid(&view, cx).1, max_x);
    let shows_last = view.read_with(cx, |v, _| {
        let (w, h) = v.body_size();
        let rh = TableView::row_height() as f64;
        v.scroll_y + h as f64 >= 5000.0 * rh && v.scroll_x + w >= v.columns().width()
    });
    assert!(shows_last, "the last row and column still show whole");
}

#[gpui::test]
fn arrow_keys_reveal_the_cursor_whole_and_keep_the_view_on_the_grid(cx: &mut TestAppContext) {
    let (view, cx) = open(Grid::new(5000, 30), cx);
    let check = |view: &gpui::Entity<TableView>, cx: &mut VisualTestContext, what: &str| {
        let (_, _, rows, columns) = on_grid(view, cx);
        assert!(rows && columns, "{what}: the view is on the grid");
        let whole = view.read_with(cx, |v, _| {
            let at = v.cursor.unwrap();
            let (w, h) = v.body_size();
            let rh = TableView::row_height() as f64;
            let c = v.columns();
            at.row as f64 * rh >= v.scroll_y && (at.row + 1) as f64 * rh <= v.scroll_y + h as f64 && c.left(at.column) >= v.scroll_x && c.right(at.column) <= v.scroll_x + w
        });
        assert!(whole, "{what}: the cursor's cell shows whole");
    };
    press(&view, cx, "down");
    for _ in 0..60 {
        press(&view, cx, "down");
    }
    check(&view, cx, "down");
    for _ in 0..12 {
        press(&view, cx, "right");
    }
    check(&view, cx, "right");
    press(&view, cx, "pagedown pagedown");
    check(&view, cx, "page down");
    for _ in 0..40 {
        press(&view, cx, "up");
    }
    check(&view, cx, "up");
    press(&view, cx, "home");
    check(&view, cx, "home");
    assert_eq!(on_grid(&view, cx).1, 0.0);
}

#[gpui::test]
fn dragging_the_scrollbar_lands_on_a_whole_row(cx: &mut TestAppContext) {
    let (view, cx) = open(Grid::new(5000, 3), cx);
    view.update(cx, |v, cx| {
        v.drag = Some(super::Drag::ThumbY { grab: 0.0 });
        let bounds = v.viewport.get();
        v.drag_to(point(bounds.origin.x, bounds.origin.y + bounds.size.height * 0.37), cx);
        v.drag_end(cx);
    });
    draw(cx);
    let (y, _, rows, _) = on_grid(&view, cx);
    assert!(y > 0.0 && rows, "the thumb moved the view to a whole row: {y}");
}
