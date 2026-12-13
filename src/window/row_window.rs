//! The sessions tree's row heights, which `ui::row_window` windows it by. With 100 sessions the tree has 300+ rows.

use crate::sessions::tree::{NodeId, Row};
use crate::ui::tree::SESSIONS;

/// The room above a repo or workspace group that follows other rows (t-5wkczafk, `sessions::tree::spaced_groups`), in
/// place of the tree's usual gap.
pub(super) const GROUP_SPACE: f32 = 14.0;
/// A repo or workspace group's label row (Hayden's D1, t-8bishrsw), shorter than a session row.
pub(super) const GROUP_ROW: f32 = 26.0;

/// A row's height before zoom, gap above included. Keep it in step with the row builders (`tree_shape`,
/// `terminal_row_body`): the `sidebar_rows_window` test checks them against the rows drawn.
pub(super) fn row_height(row: &Row, spaced: bool) -> f32 {
    match row.id {
        NodeId::Terminal { .. } => SESSIONS.leaf_height(),
        NodeId::Repo { .. } | NodeId::Workspace(_) => GROUP_ROW + if spaced { GROUP_SPACE } else { SESSIONS.gap_above() },
        _ => SESSIONS.box_step(),
    }
}
