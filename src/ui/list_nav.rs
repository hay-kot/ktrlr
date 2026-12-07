//! The keyboard cursor of every list, tree and menu: one key table (the WAI-ARIA authoring
//! practices' list and tree patterns) as a pure function, so the views keep only what a move
//! means for them (selection, scrolling, opening).

/// A key a cursor takes. `space` is Enter: a row activates on either.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NavKey {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
}

/// The cursor key a key name stands for. The caller rejects modified presses first, since each
/// view lets some of them through to its shortcuts.
pub fn nav_key(key: &str) -> Option<NavKey> {
    Some(match key {
        "up" => NavKey::Up,
        "down" => NavKey::Down,
        "left" => NavKey::Left,
        "right" => NavKey::Right,
        "home" => NavKey::Home,
        "end" => NavKey::End,
        "pageup" => NavKey::PageUp,
        "pagedown" => NavKey::PageDown,
        "enter" | "space" => NavKey::Enter,
        _ => return None,
    })
}

/// What a row tells the cursor. A flat list keeps the defaults.
pub trait NavItem {
    fn depth(&self) -> usize {
        0
    }

    /// `Some(open)` for a row that folds.
    fn expanded(&self) -> Option<bool> {
        None
    }

    /// A row the cursor never lands on: a label, a separator, a disabled entry, the current folder.
    fn skip(&self) -> bool {
        false
    }
}

/// A row of a flat list with nothing to skip.
impl NavItem for () {}

/// A row that is skipped when `true`.
impl NavItem for bool {
    fn skip(&self) -> bool {
        *self
    }
}

/// `len` rows of a flat list.
pub fn flat(len: usize) -> Vec<()> {
    vec![(); len]
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Nav {
    /// Put the cursor on this row.
    Move(usize),
    /// Fold (`false`) or open (`true`) this row; the cursor stays.
    Fold(usize, bool),
    /// Enter on this row.
    Activate(usize),
    /// Nothing to do: an end of the list, Left at the top level.
    Stay,
}

/// What Up and Down do past the first or last row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edge {
    Clamp,
    /// Menus: Down on the last row goes to the first.
    Wrap,
}

/// The rows a Page key moves, for views with no row height to measure a page by.
pub const PAGE: usize = 10;

/// Where `key` takes `cursor` among `rows`. With no cursor the first key only places it, on the
/// first row it may land on. Up and Down skip `skip()` rows, Home and End go to the ends,
/// PageUp and PageDown move `page` rows and stop at an end, Right opens a folded row or enters an
/// open one, Left folds an open row or goes to its parent.
pub fn step(
    cursor: Option<usize>,
    key: NavKey,
    rows: &[impl NavItem],
    page: usize,
    edge: Edge,
) -> Nav {
    let landing = |i: &usize| !rows[*i].skip();
    let Some(first) = (0..rows.len()).find(landing) else {
        return Nav::Stay;
    };
    let last = (0..rows.len()).rev().find(landing).unwrap_or(first);
    // A cursor left past the end by a list that shrank sits on the last row.
    let Some(at) = cursor.map(|c| c.min(rows.len() - 1)) else {
        return Nav::Move(first);
    };
    let row = &rows[at];
    let to = |target: Option<usize>| target.filter(|&t| t != at).map_or(Nav::Stay, Nav::Move);
    match key {
        NavKey::Up => to((0..at)
            .rev()
            .find(landing)
            .or_else(|| (edge == Edge::Wrap).then_some(last))),
        NavKey::Down => to((at + 1..rows.len())
            .find(landing)
            .or_else(|| (edge == Edge::Wrap).then_some(first))),
        NavKey::Home => to(Some(first)),
        NavKey::End => to(Some(last)),
        NavKey::PageUp => {
            let target = at.saturating_sub(page);
            to((0..=target)
                .rev()
                .find(landing)
                .or_else(|| (target + 1..at).find(landing)))
        }
        NavKey::PageDown => {
            let target = (at + page).min(rows.len() - 1);
            to((target..rows.len())
                .find(landing)
                .or_else(|| (at + 1..target).rev().find(landing)))
        }
        NavKey::Right => match row.expanded() {
            Some(false) => Nav::Fold(at, true),
            Some(true)
                if rows
                    .get(at + 1)
                    .is_some_and(|next| next.depth() > row.depth()) =>
            {
                Nav::Move(at + 1)
            }
            _ => Nav::Stay,
        },
        NavKey::Left => match row.expanded() {
            Some(true) => Nav::Fold(at, false),
            _ => to(rows[..at].iter().rposition(|r| r.depth() < row.depth())),
        },
        NavKey::Enter => Nav::Activate(at),
    }
}

/// Whether the cursor shows (focus-visible): a key sets it, a pointer press clears it, so a click
/// never draws a focus mark.
#[derive(Default)]
pub struct ByKeyboard(bool);

impl ByKeyboard {
    pub fn key(&mut self) {
        self.0 = true;
    }

    pub fn pointer(&mut self) {
        self.0 = false;
    }

    pub fn shows(&self) -> bool {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Nav::*;
    use NavKey::*;

    struct Row(usize, Option<bool>, bool);

    impl NavItem for Row {
        fn depth(&self) -> usize {
            self.0
        }
        fn expanded(&self) -> Option<bool> {
            self.1
        }
        fn skip(&self) -> bool {
            self.2
        }
    }

    /// 0 root (open), 1 a, 2 b (folded), 3 other (open), 4 inner
    fn tree() -> Vec<Row> {
        vec![
            Row(0, Some(true), false),
            Row(1, None, false),
            Row(1, Some(false), false),
            Row(0, Some(true), false),
            Row(1, None, false),
        ]
    }

    fn go(cursor: Option<usize>, key: NavKey, rows: &[impl NavItem]) -> Nav {
        step(cursor, key, rows, 2, Edge::Clamp)
    }

    #[test]
    fn key_names_map_and_space_is_enter() {
        assert_eq!(nav_key("pagedown"), Some(PageDown));
        assert_eq!(nav_key("space"), Some(Enter));
        assert_eq!(nav_key("a"), None);
    }

    #[test]
    fn nothing_to_move_over_stays() {
        assert_eq!(go(None, Down, &flat(0)), Stay);
        assert_eq!(go(Some(0), Enter, &flat(0)), Stay);
        assert_eq!(go(Some(0), Down, &[true, true]), Stay, "every row skipped");
    }

    #[test]
    fn the_first_key_only_places_the_cursor() {
        assert_eq!(go(None, Down, &flat(3)), Move(0));
        assert_eq!(go(None, End, &flat(3)), Move(0));
        assert_eq!(go(None, Enter, &flat(3)), Move(0));
        assert_eq!(
            go(None, Up, &[true, false, false]),
            Move(1),
            "the first row it may land on"
        );
    }

    #[test]
    fn a_flat_list_moves_and_clamps_at_its_ends() {
        let rows = flat(3);
        assert_eq!(go(Some(0), Down, &rows), Move(1));
        assert_eq!(go(Some(2), Down, &rows), Stay);
        assert_eq!(go(Some(0), Up, &rows), Stay);
        assert_eq!(go(Some(2), Up, &rows), Move(1));
        assert_eq!(go(Some(1), Home, &rows), Move(0));
        assert_eq!(go(Some(1), End, &rows), Move(2));
        assert_eq!(go(Some(0), Home, &rows), Stay);
        assert_eq!(go(Some(1), Enter, &rows), Activate(1));
        assert_eq!(go(Some(1), Right, &rows), Stay);
        assert_eq!(go(Some(1), Left, &rows), Stay);
    }

    #[test]
    fn a_menu_wraps_past_its_ends() {
        let rows = [false, false, true];
        let wrap = |at, key| step(Some(at), key, &rows, 2, Edge::Wrap);
        assert_eq!(wrap(1, Down), Move(0), "past the last row it may land on");
        assert_eq!(wrap(0, Up), Move(1));
        assert_eq!(
            step(Some(0), Down, &flat(1), 2, Edge::Wrap),
            Stay,
            "a lone row has nowhere to wrap to"
        );
    }

    #[test]
    fn skipped_rows_are_stepped_over() {
        let rows = [true, false, true, true, false, true];
        assert_eq!(go(Some(1), Down, &rows), Move(4));
        assert_eq!(go(Some(4), Up, &rows), Move(1));
        assert_eq!(go(Some(1), Up, &rows), Stay);
        assert_eq!(go(Some(4), Down, &rows), Stay);
        assert_eq!(go(Some(4), Home, &rows), Move(1));
        assert_eq!(go(Some(1), End, &rows), Move(4));
    }

    #[test]
    fn a_page_moves_by_its_rows_and_lands_on_a_row_it_may() {
        let rows = flat(6);
        assert_eq!(go(Some(0), PageDown, &rows), Move(2));
        assert_eq!(go(Some(5), PageDown, &rows), Stay);
        assert_eq!(go(Some(4), PageDown, &rows), Move(5), "stops at the end");
        assert_eq!(go(Some(4), PageUp, &rows), Move(2));
        assert_eq!(go(Some(1), PageUp, &rows), Move(0));
        let skipping = [false, false, false, true, true, false];
        assert_eq!(
            go(Some(1), PageDown, &skipping),
            Move(5),
            "a skipped target goes on to the next row it may land on"
        );
        assert_eq!(go(Some(0), PageDown, &skipping), Move(2));
    }

    #[test]
    fn right_opens_a_folded_row_then_enters_it() {
        let rows = tree();
        assert_eq!(go(Some(2), Right, &rows), Fold(2, true));
        assert_eq!(go(Some(0), Right, &rows), Move(1));
        assert_eq!(go(Some(1), Right, &rows), Stay, "a leaf");
        let childless = [Row(0, Some(true), false), Row(0, None, false)];
        assert_eq!(
            go(Some(0), Right, &childless),
            Stay,
            "an open row with nothing under it"
        );
    }

    #[test]
    fn left_folds_an_open_row_else_goes_to_the_parent() {
        let rows = tree();
        assert_eq!(go(Some(0), Left, &rows), Fold(0, false));
        assert_eq!(go(Some(1), Left, &rows), Move(0));
        assert_eq!(
            go(Some(2), Left, &rows),
            Move(0),
            "a folded row goes up too"
        );
        assert_eq!(go(Some(4), Left, &rows), Move(3));
        let top = [Row(0, Some(false), false)];
        assert_eq!(go(Some(0), Left, &top), Stay);
    }

    #[test]
    fn a_cursor_past_a_shrunk_list_sits_on_its_last_row() {
        assert_eq!(go(Some(9), Up, &flat(3)), Move(1));
        assert_eq!(go(Some(9), Down, &flat(3)), Stay);
    }

    #[test]
    fn keyboard_focus_follows_the_last_input() {
        let mut by = ByKeyboard::default();
        assert!(!by.shows());
        by.key();
        assert!(by.shows());
        by.pointer();
        assert!(!by.shows());
    }
}
