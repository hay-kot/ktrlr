//! The table's one canvas: what a frame shows, gathered in render (`Frame::new`), and painted in one pass: the body's
//! cells, rules and selection, then the fixed header row, the row numbers and the scroll thumbs over them. Only the
//! shown rows and columns are shaped and painted, so a frame costs the same at any size.

use std::ops::Range;
use std::rc::Rc;

use gpui::*;

use super::grid::Columns;
use super::pages::Cell as PageCell;
use super::{CELL_PAD, CellAt, SCROLLBAR, TableView};
use crate::settings::{color as c, z};
use crate::ui::tokens::{self, Tint};

/// A scroll thumb on a track `track` long, for content `content` long scrolled `at` of `max`: its start (offset by
/// `origin`) and its length, at least `least`.
pub fn thumb(track: f32, content: f64, max: f64, at: f64, least: f32, origin: f32) -> (f32, f32) {
    if content <= 0.0 || max <= 0.0 {
        return (origin, track);
    }
    let length = ((track as f64 * track as f64 / content) as f32).clamp(least.min(track), track);
    let start = ((at / max) as f32 * (track - length)).clamp(0.0, track - length);
    (origin + start, length)
}

struct Colors {
    background: Hsla,
    header: Hsla,
    rule: Hsla,
    text: Hsla,
    heading: Hsla,
    number: Hsla,
    number_on: Hsla,
    selection: Hsla,
    cursor: Hsla,
    thumb: Hsla,
}

/// One frame's worth of what shows, owned, so the canvas can paint it after render.
pub struct Frame {
    gutter: f32,
    row_height: f32,
    scroll_x: f32,
    scroll_y: f64,
    columns: Columns,
    rows: Range<u64>,
    shown_columns: Range<usize>,
    header: Vec<(usize, SharedString)>,
    /// Shown cells that are loaded: the row's place, the column, and the cell.
    cells: Vec<(u64, usize, PageCell)>,
    /// Row numbers to draw: the row's place and its number in the file.
    numbers: Vec<(u64, SharedString)>,
    selection: Option<(Range<u64>, Range<usize>)>,
    cursor: Option<CellAt>,
    thumb_y: Option<(f32, f32)>,
    thumb_x: Option<(f32, f32)>,
    colors: Colors,
}

impl Frame {
    pub fn new(view: &TableView, columns: &Columns, rows: Range<u64>, shown_columns: Range<usize>, window: &Window, _: &App) -> Frame {
        let mut cells = Vec::with_capacity((rows.end - rows.start) as usize * shown_columns.len());
        let mut numbers = Vec::with_capacity((rows.end - rows.start) as usize);
        for index in rows.clone() {
            let number = view.pages.row(index, shown_columns.start).map_or(index, |r| r.row);
            numbers.push((index, super::thousands(number + 1).into()));
            for column in shown_columns.clone() {
                if let Some(cell) = view.pages.cell(index, column) {
                    if !cell.text.is_empty() {
                        cells.push((index, column, cell.clone()));
                    }
                }
            }
        }
        let sort = view.pending.as_ref().unwrap_or(&view.order).sort;
        let header = shown_columns
            .clone()
            .map(|column| {
                let name = view.facts.header.get(column).cloned().unwrap_or_default();
                let mark = match sort {
                    Some((c, false)) if c as usize == column => " \u{2191}",
                    Some((c, true)) if c as usize == column => " \u{2193}",
                    _ => "",
                };
                (column, format!("{name}{mark}").into())
            })
            .collect();
        let bounds = view.viewport.get();
        let (max_x, max_y) = view.max_scroll(columns);
        let local_thumb = |(start, length): (f32, f32), origin: Pixels| (start - f32::from(origin), length);
        let thumb_y = (max_y > 0.0).then(|| local_thumb(view.thumb_y(), bounds.origin.y));
        let thumb_x = (max_x > 0.0).then(|| local_thumb(view.thumb_x(), bounds.origin.x));
        let focused = view.focus.is_focused(window);
        let border = c("border");
        Frame {
            gutter: view.gutter_width(),
            row_height: TableView::row_height(),
            scroll_x: view.scroll_x,
            scroll_y: view.scroll_y,
            columns: columns.clone(),
            rows,
            shown_columns,
            header,
            cells,
            numbers,
            selection: view.selection(),
            cursor: view.cursor,
            thumb_y,
            thumb_x,
            colors: Colors {
                background: c("background"),
                header: c("surface"),
                rule: tokens::tint(border, Tint::Fill),
                text: c("foreground"),
                heading: c("muted"),
                number: c("dim"),
                number_on: c("foreground"),
                selection: tokens::tint(c("focus"), Tint::Wash),
                cursor: if focused { c("focus") } else { tokens::tint(c("focus"), Tint::Edge) },
                thumb: tokens::tint(c("dim"), Tint::Edge),
            },
        }
    }

    /// The header's right edges, in window coordinates, as grab areas for a resize.
    fn edges(&self, bounds: Bounds<Pixels>) -> Vec<Bounds<Pixels>> {
        let slop = f32::from(z(super::EDGE_SLOP));
        self.shown_columns
            .clone()
            .filter_map(|column| {
                let x = self.gutter + self.columns.right(column) - self.scroll_x;
                (x > self.gutter).then(|| Bounds::new(bounds.origin + point(px(x - slop), px(0.0)), size(px(slop * 2.0), px(self.row_height))))
            })
            .collect()
    }

    fn x_of(&self, column: usize) -> f32 {
        self.gutter + self.columns.left(column) - self.scroll_x
    }

    fn y_of(&self, row: u64) -> f32 {
        (self.row_height as f64 + row as f64 * self.row_height as f64 - self.scroll_y) as f32
    }

    fn paint(&self, bounds: Bounds<Pixels>, font: &Font, font_size: Pixels, window: &mut Window, cx: &mut App) -> usize {
        let o = bounds.origin;
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let rect = |x: f32, y: f32, width: f32, height: f32| Bounds::new(o + point(px(x), px(y)), size(px(width.max(0.0)), px(height.max(0.0))));
        let rh = self.row_height;
        let pad = f32::from(z(CELL_PAD));
        window.paint_quad(fill(bounds, self.colors.background));
        let body = rect(self.gutter, rh, w - self.gutter, h - rh);
        let content_right = (self.gutter + self.columns.width() - self.scroll_x).min(w);
        let mut painted = 0;
        window.with_content_mask(Some(ContentMask { bounds: body }), |window| {
            if let Some((rows, columns)) = &self.selection {
                let (r0, r1) = (rows.start.max(self.rows.start), rows.end.min(self.rows.end));
                let (c0, c1) = (columns.start.max(self.shown_columns.start), columns.end.min(self.shown_columns.end));
                if r0 < r1 && c0 < c1 {
                    let (x0, x1) = (self.x_of(c0), self.x_of(c1 - 1) + self.columns.right(c1 - 1) - self.columns.left(c1 - 1));
                    window.paint_quad(fill(rect(x0, self.y_of(r0), x1 - x0, (r1 - r0) as f32 * rh), self.colors.selection));
                }
            }
            for row in self.rows.clone() {
                window.paint_quad(fill(rect(self.gutter, self.y_of(row + 1) - 1.0, content_right - self.gutter, 1.0), self.colors.rule));
            }
            let body_bottom = self.y_of(self.rows.end).min(h);
            for column in self.shown_columns.clone() {
                let x = self.x_of(column) + self.columns.right(column) - self.columns.left(column);
                window.paint_quad(fill(rect(x - 1.0, rh, 1.0, body_bottom - rh), self.colors.rule));
            }
            for (row, column, cell) in &self.cells {
                let (x, width) = (self.x_of(*column), self.columns.right(*column) - self.columns.left(*column));
                let cell_bounds = rect(x, self.y_of(*row), width - 1.0, rh);
                paint_text(&cell.text, font, font_size, self.colors.text, cell_bounds, pad, cell.numeric, rh, window, cx);
                painted += 1;
            }
            if let Some(at) = self.cursor.filter(|at| self.rows.contains(&at.row) && self.shown_columns.contains(&at.column)) {
                let width = self.columns.right(at.column) - self.columns.left(at.column);
                window.paint_quad(outline(rect(self.x_of(at.column), self.y_of(at.row), width, rh), self.colors.cursor, BorderStyle::Solid));
            }
        });
        // The header row stays put over the body.
        window.paint_quad(fill(rect(0.0, 0.0, w, rh), self.colors.header));
        window.paint_quad(fill(rect(0.0, rh - 1.0, w, 1.0), c("border")));
        let mut heading_font = font.clone();
        heading_font.weight = FontWeight::SEMIBOLD;
        window.with_content_mask(Some(ContentMask { bounds: rect(self.gutter, 0.0, w - self.gutter, rh) }), |window| {
            for (column, name) in &self.header {
                let (x, width) = (self.x_of(*column), self.columns.right(*column) - self.columns.left(*column));
                paint_text(name, &heading_font, font_size, self.colors.heading, rect(x, 0.0, width - 1.0, rh), pad, false, rh, window, cx);
                window.paint_quad(fill(rect(x + width - 1.0, f32::from(z(6.0)), 1.0, rh - f32::from(z(12.0))), self.colors.rule));
            }
        });
        // The row numbers stay put at the left.
        window.paint_quad(fill(rect(0.0, rh, self.gutter, h - rh), self.colors.header));
        window.paint_quad(fill(rect(self.gutter - 1.0, 0.0, 1.0, h), c("border")));
        let selected_rows = self.selection.as_ref().map(|(rows, _)| rows.clone());
        window.with_content_mask(Some(ContentMask { bounds: rect(0.0, rh, self.gutter, h - rh) }), |window| {
            for (row, number) in &self.numbers {
                let on = selected_rows.as_ref().is_some_and(|r| r.contains(row));
                let color = if on { self.colors.number_on } else { self.colors.number };
                paint_text(number, font, font_size, color, rect(0.0, self.y_of(*row), self.gutter - 1.0, rh), pad, true, rh, window, cx);
            }
        });
        let bar = f32::from(z(SCROLLBAR));
        let inset = f32::from(z(2.0));
        let round = |b: Bounds<Pixels>| fill(b, self.colors.thumb).corner_radii(px(f32::from(z(tokens::radius::SM))));
        if let Some((start, length)) = self.thumb_y {
            window.paint_quad(round(rect(w - bar + inset, start, bar - inset * 2.0, length)));
        }
        if let Some((start, length)) = self.thumb_x {
            window.paint_quad(round(rect(start, h - bar + inset, length, bar - inset * 2.0)));
        }
        painted
    }
}

/// One line of text in a cell, clipped to it: left-aligned, or right-aligned for a number.
#[allow(clippy::too_many_arguments)]
fn paint_text(text: &SharedString, font: &Font, font_size: Pixels, color: Hsla, cell: Bounds<Pixels>, pad: f32, right: bool, height: f32, window: &mut Window, cx: &mut App) {
    if text.is_empty() || cell.size.width <= px(0.0) {
        return;
    }
    // Shaping costs by length: a cell never shapes much more than its column can show.
    let room = (f32::from(cell.size.width) / f32::from(font_size) * 2.5).ceil() as usize + 2;
    let shown: SharedString = match text.char_indices().nth(room) {
        Some((at, _)) => SharedString::from(text[..at].to_owned()),
        None => text.clone(),
    };
    let run = TextRun { len: shown.len(), font: font.clone(), color, background_color: None, underline: None, strikethrough: None };
    let line = window.text_system().shape_line(shown, font_size, &[run], None);
    let x = if right { (cell.right() - px(pad) - line.width()).max(cell.left() + px(pad)) } else { cell.left() + px(pad) };
    window.with_content_mask(Some(ContentMask { bounds: cell }), |window| {
        let _ = line.paint(point(x, cell.top()), px(height), TextAlign::Left, None, window, cx);
    });
}

/// The table's canvas. It measures the font's digit width and keeps the canvas bounds for the view, gives the header
/// edges the resize cursor, and while a drag is on follows the pointer from the window's capture phase, so the drag
/// goes on outside the table.
pub fn canvas_for(frame: Frame, viewport: Rc<std::cell::Cell<Bounds<Pixels>>>, char_width: Rc<std::cell::Cell<f32>>, view: WeakEntity<TableView>, dragging: bool) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let style = window.text_style();
            let font = style.font();
            let font_size = style.font_size.to_pixels(window.rem_size());
            let run = TextRun { len: 10, font: font.clone(), color: Hsla::default(), background_color: None, underline: None, strikethrough: None };
            let digit = f32::from(window.text_system().shape_line("0000000000".into(), font_size, &[run], None).width()) / 10.0;
            let moved = viewport.replace(bounds) != bounds;
            let measured = (char_width.replace(digit) - digit).abs() > 0.01;
            if moved || measured {
                window.on_next_frame(|window, _| window.refresh());
            }
            let edges: Vec<Hitbox> = frame.edges(bounds).into_iter().map(|b| window.insert_hitbox(b, HitboxBehavior::Normal)).collect();
            (frame, edges, font, font_size)
        },
        move |bounds, (frame, edges, font, font_size), window, cx| {
            let started = std::time::Instant::now();
            for edge in &edges {
                window.set_cursor_style(CursorStyle::ResizeLeftRight, edge);
            }
            let painted = frame.paint(bounds, &font, font_size, window, cx);
            if dragging {
                let moves = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        moves.update(cx, |view, cx| view.drag_to(event.position, cx)).ok();
                    }
                });
                let ups = view.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        ups.update(cx, |view, cx| view.drag_end(cx)).ok();
                    }
                });
            }
            crate::bench::table_paint(started.elapsed(), painted);
        },
    )
    .size_full()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_thumb_is_in_proportion_and_never_shorter_than_its_least() {
        assert_eq!(super::thumb(100.0, 200.0, 100.0, 0.0, 10.0, 5.0), (5.0, 50.0));
        assert_eq!(super::thumb(100.0, 200.0, 100.0, 100.0, 10.0, 0.0), (50.0, 50.0));
        let (start, length) = super::thumb(100.0, 1e9, 1e9 - 100.0, 1e9 - 100.0, 30.0, 0.0);
        assert_eq!((start, length), (70.0, 30.0), "ten million rows still get a thumb you can grab");
        assert_eq!(super::thumb(100.0, 50.0, 0.0, 0.0, 10.0, 0.0), (0.0, 100.0));
    }
}
