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
                Row { row, cells: columns.map(|c| format!("r{row}c{c}")).collect(), cut: vec![] }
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
