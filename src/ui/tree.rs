//! One tree row for every tree that nests. File-system trees (Drive's files, the diff pane's files, file pickers)
//! use a fixed indent step and Zed-style indent guides, a 1 px line per ancestor level that runs the length of
//! its children. Rows are listed parent first and a parent's rows follow it without a gap, so a row at
//! depth `d` lies inside an open folder at every level `0..d`: each row draws those `d` guides itself
//! and the guides of a folder's rows join into one line, with no per-row knowledge of siblings.
//! Session-like trees (sessions, chats, terminals, agents and the Code sidebar's other sections) use `SESSIONS`:
//! a small gap above each row and an L connector under a session instead of guides.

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
    /// Space above each box row (a group, session or leaf of a flat list); 0 for a tree whose guides must run unbroken.
    gap_above: f32,
    /// The gap between a row's parts.
    part_gap: f32,
    /// The height of a leaf row that hangs from a connector (a terminal under its session).
    leaf_height: f32,
    /// Whether a leaf draws an L connector (`stem`) and no tree draws indent guides.
    connectors: bool,
}

/// Drive's and the diff pane's file trees.
pub const FILES: Tree = Tree {
    left: 10.0,
    right: 10.0,
    folds: true,
    gap_above: 0.0,
    part_gap: 6.0,
    leaf_height: ROW_HEIGHT,
    connectors: false,
};

/// A flat list in a dialog's bordered box (Drive's Send to agent): one inset on both sides, so a row's text, its
/// trailing columns and the section labels line up with the box's edge.
pub const LIST: Tree = Tree {
    left: 12.0,
    right: 12.0,
    folds: false,
    gap_above: 0.0,
    part_gap: 6.0,
    leaf_height: ROW_HEIGHT,
    connectors: false,
};

/// A session-like tree in a sidebar section: sessions, chats, terminals, agents, tasks, schedules, inboxes and
/// workflows (Hayden, t-gyu0xfaq). Rows are 4 px apart and inset 14 px, a terminal is a 28 px leaf under an L
/// connector, and no tree draws indent guides. Its levels do not fold.
pub const SESSIONS: Tree = Tree {
    left: 14.0,
    right: 12.0,
    folds: false,
    gap_above: 4.0,
    part_gap: 8.0,
    leaf_height: 28.0,
    connectors: true,
};

/// The column a connector is drawn in: the L's vertical starts under a session name's first letter and the
/// leaf's icon follows it.
const STEM: f32 = 14.0;

impl Tree {
    /// A row: the depth's indent and guides, a fold chevron where the tree folds (`fold` is a folder's
    /// open state, `None` a leaf), the icon (`file_tree::row_icon` or a mark of the same size) and the
    /// label, which truncates. Callers add the row's id, hover, selection and trailing parts.
    pub fn row(
        &self,
        depth: usize,
        fold: Option<bool>,
        row_icon: impl IntoElement,
        label: impl IntoElement,
    ) -> Div {
        let chevron = self.folds.then(|| {
            div()
                .flex_none()
                .w(z(sidebar_icons::CHEVRON))
                .when_some(fold, |d, open| {
                    d.child(icon(
                        if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        sidebar_icons::CHEVRON,
                        c("dim"),
                    ))
                })
        });
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(self.part_gap))
            .mt(z(self.gap_above))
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

    /// Where the row's trailing parts end: this far in from its right edge.
    pub fn right(&self) -> f32 {
        self.right
    }

    /// The space above a box row.
    pub fn gap_above(&self) -> f32 {
        self.gap_above
    }

    /// The gap between a row's parts.
    pub fn part_gap(&self) -> f32 {
        self.part_gap
    }

    /// The height of a leaf row (a terminal under its session).
    pub fn leaf_height(&self) -> f32 {
        self.leaf_height
    }

    /// How far a box row advances the list: its gap and its height.
    pub fn box_step(&self) -> f32 {
        self.gap_above + ROW_HEIGHT
    }

    /// Where a row at `depth` starts its first column (the chevron, or the icon).
    pub fn indent(&self, depth: usize) -> f32 {
        self.left + STEP * depth as f32
    }

    /// The x of level `level`'s guide: the middle of that level's first column, so the line hangs from
    /// the folder's chevron (or icon) above its children.
    pub fn guide_x(&self, level: usize) -> f32 {
        let lead = if self.folds {
            sidebar_icons::CHEVRON
        } else {
            sidebar_icons::ROW_ICON
        };
        (self.indent(level) + lead / 2.0).floor()
    }

    /// A leaf's L connector, in the `dim` token (Hive's guides read at a glance; `border` disappears on the
    /// sidebar): the vertical comes from the row above, ends at the middle of the last leaf and runs on through the
    /// others.
    pub fn stem(&self, last: bool) -> Div {
        let line = c("dim");
        div()
            .relative()
            .w(z(STEM))
            .h_full()
            .flex_none()
            .child(
                div()
                    .absolute()
                    .left(z(4.0))
                    .top_0()
                    .w(px(1.0))
                    .when(last, |d| d.h(relative(0.5)))
                    .when(!last, |d| d.h_full())
                    .bg(line),
            )
            .child(
                div()
                    .absolute()
                    .left(z(4.0))
                    .top(relative(0.5))
                    .w(z(8.0))
                    .h(px(1.0))
                    .bg(line),
            )
    }

    /// The guides a row at `depth` draws: one per level above it, the row's full height. A tree with
    /// connectors draws none.
    pub fn guides(&self, depth: usize) -> impl Iterator<Item = Div> + use<> {
        let tree = *self;
        (0..if self.connectors { 0 } else { depth }).map(move |level| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(z(tree.guide_x(level)))
                .w(px(1.0))
                .bg(c("guide"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{FILES, SESSIONS, STEP, Tree};
    use crate::ui::sidebar_icons;

    fn guides_hang_between_parent_and_child(tree: Tree, lead: f32) {
        for level in 0..6 {
            let x = tree.guide_x(level);
            assert!(
                x > tree.indent(level) && x < tree.indent(level) + lead,
                "level {level}'s guide sits inside its folder's first column"
            );
            assert!(
                x + 1.0 < tree.indent(level + 1),
                "level {level}'s guide stays left of its children's first column"
            );
            assert_eq!(
                tree.guide_x(level + 1) - x,
                STEP,
                "guides step with the indent"
            );
        }
    }

    #[test]
    fn a_files_guide_hangs_from_its_folders_chevron() {
        guides_hang_between_parent_and_child(FILES, sidebar_icons::CHEVRON);
    }

    #[test]
    fn a_row_draws_one_guide_per_level_above_it() {
        assert_eq!(FILES.guides(0).count(), 0);
        assert_eq!(FILES.guides(3).count(), 3);
    }

    #[test]
    fn a_sessions_tree_draws_connectors_and_no_guides() {
        assert_eq!(SESSIONS.guides(3).count(), 0);
        assert_eq!(
            (
                SESSIONS.indent(0),
                SESSIONS.box_step(),
                SESSIONS.leaf_height()
            ),
            (14.0, 34.0, 28.0)
        );
        assert_eq!(
            (FILES.box_step(), FILES.leaf_height()),
            (super::ROW_HEIGHT, super::ROW_HEIGHT)
        );
    }
}
