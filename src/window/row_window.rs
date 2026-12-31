//! The sessions tree's row heights, which `ui::row_window` windows it by. With 100 sessions the tree has 300+ rows.

use crate::sessions::tree::{NodeId, Row, is_label};
use crate::ui::section;
use crate::ui::tree::SESSIONS;

/// A row's height before zoom, gap above included. Keep it in step with the row builders (`group_row`, `session_row`,
/// `terminal_row_body`): the `sidebar_rows_window` test checks them against the rows drawn.
pub(super) fn row_height(row: &Row, spaced: bool) -> f32 {
    match row.id {
        _ if is_label(&row.id) => section::label_height(spaced),
        // A pinned terminal with no session over it is a row of its own.
        NodeId::Terminal { .. } if row.level > 0 => SESSIONS.leaf_height(),
        _ => SESSIONS.box_step(),
    }
}

/// The rows for `section::few_rows`.
pub(super) fn sizes<'a>(rows: &'a [Row], spaced: &'a [bool]) -> impl Iterator<Item = (bool, f32)> + 'a {
    rows.iter().zip(spaced).map(|(row, spaced)| (is_label(&row.id) && row.expanded != Some(false), row_height(row, *spaced)))
}
