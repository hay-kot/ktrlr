//! The sessions tree's row heights, which `ui::row_window` windows it by. With 100 sessions the tree has 300+ rows.

use crate::sessions::tree::{NodeId, Row, is_label};
use crate::ui::section;
use crate::ui::tree::SESSIONS;

/// A row's height before zoom, gap above included. Keep it in step with the row builders (`group_row`, `session_row`,
/// `terminal_row_body`): the `sidebar_rows_window` test checks them against the rows drawn.
pub(super) fn row_height(row: &Row, spaced: bool) -> f32 {
    match row.id {
        _ if is_label(&row.id) => section::label_height(spaced),
        NodeId::Terminal { .. } => SESSIONS.leaf_height(),
        _ => SESSIONS.box_step(),
    }
}
