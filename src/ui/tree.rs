//! One tree row for every tree that nests (Drive's files, the diff pane's files, the Inbox section):
//! a fixed indent step and Zed-style indent guides, a 1 px line per ancestor level that runs the length of
//! its children. Rows are listed parent first and a parent's rows follow it without a gap, so a row at
//! depth `d` lies inside an open folder at every level `0..d`: each row draws those `d` guides itself
//! and the guides of a folder's rows join into one line, with no per-row knowledge of siblings.

use crate::ui::tokens;
use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::icons::{Icon, icon};
use super::sidebar_icons;
use crate::settings::{color as c, z};

/// The height of a tree row.
pub const ROW_HEIGHT: f32 = 30.0;

/// How far each level moves right: about one icon and its gap, as Zed's project panel steps.
pub const STEP: f32 = 16.0;

/// The look of one kind of tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tree {
    /// Where depth 0 starts.
    left: f32,
    right: f32,
    /// Whether rows lead with a fold chevron. A tree that folds keeps the chevron's place on a file, so its
    /// icon lines up under its folder's; one that doesn't leads with the icon.
    folds: bool,
}

/// Drive's and the diff pane's file trees.
pub const FILES: Tree = Tree { left: 10.0, right: 10.0, folds: true };

/// A tree inside a sidebar section, at the sections' row insets. Its levels do not fold.
pub const SIDEBAR: Tree = Tree { left: 16.0, right: 12.0, folds: false };

/// A flat list in a dialog's bordered box (Drive's Send to agent): one inset on both sides, so a row's text, its
/// trailing columns and the section labels line up with the box's edge.
pub const LIST: Tree = Tree { left: 12.0, right: 12.0, folds: false };

impl Tree {
    /// A row: the depth's indent and guides, a fold chevron where the tree folds (`fold` is a folder's
    /// open state, `None` a leaf), the icon (`file_tree::row_icon` or a mark of the same size) and the
    /// label, which truncates. Callers add the row's id, hover, selection and trailing parts.
    pub fn row(&self, depth: usize, fold: Option<bool>, row_icon: impl IntoElement, label: impl IntoElement) -> Div {
        let chevron = self.folds.then(|| {
            div().flex_none().w(z(sidebar_icons::CHEVRON)).when_some(fold, |d, open| d.child(icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim"))))
        });
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(6.0))
            .h(z(ROW_HEIGHT))
            .pl(z(self.indent(depth)))
            .pr(z(self.right))
            .text_size(z(tokens::text::BODY))
            .text_color(c("foreground"))
            .children(self.guides(depth))
            .children(chevron)
            .child(row_icon)
            .child(div().flex_1().min_w_0().truncate().child(label))
    }

    /// Where a row at `depth` starts its first column (the chevron, or the icon).
    /// Where the row's trailing parts end: this far in from its right edge.
    pub fn right(&self) -> f32 {
        self.right
    }

    pub fn indent(&self, depth: usize) -> f32 {
        self.left + STEP * depth as f32
    }

    /// The x of level `level`'s guide: the middle of that level's first column, so the line hangs from
    /// the folder's chevron (or icon) above its children.
    pub fn guide_x(&self, level: usize) -> f32 {
        let lead = if self.folds { sidebar_icons::CHEVRON } else { sidebar_icons::ROW_ICON };
        (self.indent(level) + lead / 2.0).floor()
    }

    /// The guides a row at `depth` draws: one per level above it, the row's full height.
    pub fn guides(&self, depth: usize) -> impl Iterator<Item = Div> + use<> {
        let tree = *self;
        (0..depth).map(move |level| div().absolute().top_0().bottom_0().left(z(tree.guide_x(level))).w(px(1.0)).bg(c("guide")))
    }
}

#[cfg(test)]
mod tests {
    use super::{FILES, SIDEBAR, STEP, Tree};
    use crate::ui::sidebar_icons;

    fn guides_hang_between_parent_and_child(tree: Tree, lead: f32) {
        for level in 0..6 {
            let x = tree.guide_x(level);
            assert!(x > tree.indent(level) && x < tree.indent(level) + lead, "level {level}'s guide sits inside its folder's first column");
            assert!(x + 1.0 < tree.indent(level + 1), "level {level}'s guide stays left of its children's first column");
            assert_eq!(tree.guide_x(level + 1) - x, STEP, "guides step with the indent");
        }
    }

    #[test]
    fn a_files_guide_hangs_from_its_folders_chevron() {
        guides_hang_between_parent_and_child(FILES, sidebar_icons::CHEVRON);
    }

    #[test]
    fn a_sidebar_guide_hangs_from_its_parents_icon() {
        guides_hang_between_parent_and_child(SIDEBAR, sidebar_icons::ROW_ICON);
    }

    #[test]
    fn a_row_draws_one_guide_per_level_above_it() {
        assert_eq!(FILES.guides(0).count(), 0);
        assert_eq!(FILES.guides(3).count(), 3);
        assert_eq!(SIDEBAR.guides(1).count(), 1);
    }
}
