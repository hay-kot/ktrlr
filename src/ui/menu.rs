//! The popover menu: its entries, its drawing and the keyboard cursor its owner keeps while it is open.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::list_nav::{self, Edge, Nav, NavItem, NavKey};
use super::{Button, ButtonKind, Icon, Tip, icon, popover, popover::MenuAt, tokens};
use crate::settings::{color as c, z};

/// One line of a popover menu.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuEntry {
    Label(SharedString),
    Item {
        id: SharedString,
        label: SharedString,
        icon: Option<Icon>,
        checked: bool,
        hint: Option<SharedString>,
        /// A second, quieter line under the label. The row grows to fit it.
        detail: Option<SharedString>,
        /// A neutral pill after the label, such as a kind.
        tag: Option<SharedString>,
        /// A run's mark in place of the icon: a spinner while it runs.
        run: Option<crate::status::RunStatus>,
        /// A clock that counts up from this Unix ms instant, after the hint: how long something has run.
        since: Option<u64>,
        /// A button at the row's end that acts on it in place.
        action: Option<RowAction>,
    },
    /// An action that cannot run now: it stays, faded, and `why` is its tooltip.
    Disabled {
        label: SharedString,
        icon: Option<Icon>,
        why: SharedString,
    },
    Separator,
}

/// A button on a menu row. Its click goes to the menu's `on_select` with this id, and the menu stays open.
#[derive(Clone, Debug, PartialEq)]
pub struct RowAction {
    pub id: SharedString,
    pub label: SharedString,
    pub tip: SharedString,
    /// Faded: `tip` says why it cannot run.
    pub disabled: bool,
}

impl MenuEntry {
    pub fn item(id: impl Into<SharedString>, label: impl Into<SharedString>, icon: Option<Icon>, checked: bool) -> Self {
        MenuEntry::Item { id: id.into(), label: label.into(), icon, checked, hint: None, detail: None, tag: None, run: None, since: None, action: None }
    }

    pub fn action(mut self, button: RowAction) -> Self {
        if let MenuEntry::Item { action, .. } = &mut self {
            *action = Some(button);
        }
        self
    }

    pub fn detail(mut self, text: impl Into<SharedString>) -> Self {
        if let MenuEntry::Item { detail, .. } = &mut self {
            *detail = Some(text.into());
        }
        self
    }

    pub fn tag(mut self, text: impl Into<SharedString>) -> Self {
        if let MenuEntry::Item { tag, .. } = &mut self {
            *tag = Some(text.into());
        }
        self
    }

    pub fn since(mut self, started_at_ms: u64) -> Self {
        if let MenuEntry::Item { since, .. } = &mut self {
            *since = Some(started_at_ms);
        }
        self
    }

    pub fn run(mut self, status: crate::status::RunStatus) -> Self {
        if let MenuEntry::Item { run, .. } = &mut self {
            *run = Some(status);
        }
        self
    }

    /// A quiet note after the label, such as the key that does the same.
    pub fn hint(mut self, text: impl Into<SharedString>) -> Self {
        if let MenuEntry::Item { hint, .. } = &mut self {
            *hint = Some(text.into());
        }
        self
    }

    pub fn disabled(label: impl Into<SharedString>, icon: Option<Icon>, why: impl Into<SharedString>) -> Self {
        MenuEntry::Disabled { label: label.into(), icon, why: why.into() }
    }
}

impl NavItem for MenuEntry {
    fn skip(&self) -> bool {
        !matches!(self, MenuEntry::Item { .. })
    }
}

/// What a key did to an open menu.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuKey {
    /// Enter on an item: run it, then close the menu.
    Pick(SharedString),
    Dismiss,
    /// The cursor moved, or the key belongs to the menu while it is open: redraw.
    Handled,
    /// Not a menu key: the owner may act on it.
    Ignored,
}

/// A menu's keyboard cursor. The owner keeps it beside the menu's state, makes a fresh one each time
/// the menu opens, and forwards key presses to `handle_key`.
#[derive(Default)]
pub struct MenuList {
    cursor: Option<usize>,
}

impl MenuList {
    /// Up and Down wrap, Home and End go to the ends, Enter picks the cursor's item and Esc dismisses.
    /// Labels, separators and disabled entries are skipped. A letter jumps to the next item (after the
    /// cursor, wrapping) whose label starts with it. A letter that matches nothing is still `Handled`,
    /// so the owner's own letter shortcuts do not fire under an open menu.
    pub fn handle_key(&mut self, keystroke: &Keystroke, entries: &[MenuEntry]) -> MenuKey {
        let m = keystroke.modifiers;
        let letter = Self::letter(keystroke);
        if m.platform || m.control || m.alt || m.function || (m.shift && letter.is_none()) {
            return MenuKey::Ignored;
        }
        if keystroke.key == "escape" {
            return MenuKey::Dismiss;
        }
        if let Some(letter) = letter {
            if let Some(found) = self.next_starting_with(letter, entries) {
                self.cursor = Some(found);
            }
            return MenuKey::Handled;
        }
        let Some(key) = list_nav::nav_key(&keystroke.key) else { return MenuKey::Ignored };
        match key {
            NavKey::Left | NavKey::Right => MenuKey::Ignored,
            NavKey::Enter => match self.cursor.and_then(|at| entries.get(at)) {
                Some(MenuEntry::Item { id, .. }) => MenuKey::Pick(id.clone()),
                _ => MenuKey::Handled,
            },
            // With no cursor yet any key only places it on the first item, so End looks the last one up itself.
            NavKey::End if self.cursor.is_none() => {
                self.cursor = entries.iter().rposition(|entry| !entry.skip());
                MenuKey::Handled
            }
            key => {
                if let Nav::Move(to) = list_nav::step(self.cursor, key, entries, list_nav::PAGE, Edge::Wrap) {
                    self.cursor = Some(to);
                }
                MenuKey::Handled
            }
        }
    }

    fn letter(keystroke: &Keystroke) -> Option<char> {
        let mut chars = keystroke.key_char.as_deref()?.chars();
        let letter = chars.next().filter(|ch| ch.is_alphanumeric())?;
        chars.next().is_none().then_some(letter)
    }

    fn next_starting_with(&self, letter: char, entries: &[MenuEntry]) -> Option<usize> {
        let after = self.cursor.map_or(0, |at| at + 1);
        let starts = |entry: &MenuEntry| match entry {
            MenuEntry::Item { label, .. } => label.chars().next().is_some_and(|first| first.to_lowercase().eq(letter.to_lowercase())),
            _ => false,
        };
        (after..entries.len()).chain(0..after.min(entries.len())).find(|&i| starts(&entries[i]))
    }
}

const MARK: f32 = 13.0;
/// A menu whose rows have a second line is this wide (Hayden's subagent list, t-hzkephj5).
const DETAILED_WIDTH: f32 = 320.0;

/// A popover menu at a window position. A pick, by click or by Enter in `MenuList::handle_key`, calls
/// `on_select` with the item's id and then `on_dismiss`; a click outside calls `on_dismiss` alone, and one on a row's button
/// (`RowAction`) `on_select` alone.
pub fn menu<Id, Select, Dismiss>(id: Id, at: MenuAt, list: &MenuList, entries: Vec<MenuEntry>, on_select: Select, on_dismiss: Dismiss) -> impl IntoElement + use<Id, Select, Dismiss>
where
    Id: Into<ElementId>,
    Select: Fn(&SharedString, &mut Window, &mut App) + 'static,
    Dismiss: Fn(&mut Window, &mut App) + 'static,
{
    let on_select = Rc::new(on_select);
    let on_dismiss = Rc::new(on_dismiss);
    let cursor = list.cursor;
    let dismiss_outside = on_dismiss.clone();
    // A second line can be long (a command, a path): it cuts at this width instead of widening the menu to it.
    let has_details = entries.iter().any(|e| matches!(e, MenuEntry::Item { detail: Some(_), .. }));
    let body = div()
        .id(id.into())
        .occlude()
        .flex()
        .flex_col()
        .min_w(z(180.0))
        .when(has_details, |d| d.w(z(DETAILED_WIDTH)))
        .max_h(z(420.0))
        .overflow_y_scroll()
        .p(z(4.0))
        .rounded(z(tokens::radius::LG))
        .border_1()
        .border_color(c("border"))
        .bg(c("popover"))
        .shadow_lg()
        .text_size(z(tokens::text::BODY))
        .on_mouse_down_out(move |_, window, cx| dismiss_outside(window, cx))
        .children(entries.into_iter().enumerate().map(|(n, entry)| {
            match entry {
                MenuEntry::Label(text) => div().px(z(8.0)).pt(z(6.0)).pb(z(2.0)).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(text).into_any_element(),
                MenuEntry::Separator => div().my(z(4.0)).h(px(1.0)).bg(c("border")).into_any_element(),
                MenuEntry::Disabled { label, icon: kind, why } => div()
                    .id(("menu-item", n))
                    .flex()
                    .items_center()
                    .gap(z(8.0))
                    .h(z(tokens::size::MENU_ROW))
                    .px(z(8.0))
                    .opacity(tokens::fade::DISABLED)
                    .text_color(c("foreground"))
                    .tooltip(move |_, cx| cx.new(|_| Tip(why.clone())).into())
                    .when_some(kind, |d, i| d.child(icon(i, 13.0, c("muted"))))
                    .child(div().flex_1().whitespace_nowrap().child(label))
                    .into_any_element(),
                MenuEntry::Item { id, label, icon: kind, checked, hint, detail, tag, run, since, action } => {
                    let (on_select, on_dismiss) = (on_select.clone(), on_dismiss.clone());
                    let act = on_select.clone();
                    let has_action = action.is_some();
                    let line = div()
                        .flex()
                        .items_center()
                        .gap(z(8.0))
                        .h(z(tokens::size::MENU_ROW))
                        .when_some(run, |d, run| d.child(super::status_mark::run_mark(run, MARK)))
                        .when_some(kind.filter(|_| run.is_none()), |d, i| d.child(icon(i, MARK, c("muted"))))
                        .child(div().flex_1().min_w_0().whitespace_nowrap().when(detail.is_some(), |d| d.truncate()).child(label))
                        .when_some(tag, |d, tag| d.child(super::chip(tag, None, super::Tone::Neutral).flex_none()))
                        .when_some(hint, |d, hint| d.child(div().flex_none().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(hint)))
                        .when_some(since, |d, since| d.child(div().flex_none().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(super::time::live_clock(("menu-clock", n), since))))
                        .when_some(action, |d, RowAction { id, label, tip, disabled }| {
                            // The slot takes the click of a faded button too, so that it never picks the row under it.
                            d.child(div().id(("menu-action-slot", n)).flex_none().child(Button::new(("menu-action", n), label, ButtonKind::Secondary).in_row().tip(tip).disabled(disabled)).on_click(
                                move |_, window, cx| {
                                    cx.stop_propagation();
                                    if !disabled {
                                        act(&id, window, cx);
                                    }
                                },
                            ))
                        })
                        .when(!has_action, |d| d.child(div().flex_none().w(z(14.0)).when(checked, |d| d.child(icon(Icon::Check, MARK, c("accent"))))));
                    let lead = run.is_some() || kind.is_some();
                    div()
                        .id(("menu-item", n))
                        .flex()
                        .flex_col()
                        .px(z(8.0))
                        .when(detail.is_some(), |d| d.pb(z(6.0)))
                        .rounded(z(tokens::radius::CONTROL_SM))
                        .cursor_pointer()
                        .text_color(c("foreground"))
                        .when(cursor == Some(n), |d| d.bg(c("selected")))
                        .hover(|s| s.bg(c("hover")))
                        .child(line)
                        .when_some(detail, |d, detail| d.child(div().mt(z(-4.0)).when(lead, |d| d.pl(z(MARK + 8.0))).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).truncate().child(detail)))
                        .on_click(move |_, window, cx| {
                            on_select(&id, window, cx);
                            on_dismiss(window, cx);
                        })
                        .into_any_element()
                }
            }
        }));
    deferred(popover::place(at).child(body)).with_priority(2)
}

#[cfg(test)]
mod tests {
    // `use super::*` brings `gpui::test` in, which shadows the built-in `#[test]`, so the tests name it in full.
    use super::*;

    fn press(key: &str) -> Keystroke {
        Keystroke { modifiers: Modifiers::default(), key: key.into(), key_char: (key.chars().count() == 1).then(|| key.to_owned()), ..Keystroke::default() }
    }

    fn with(key: &str, modifiers: Modifiers) -> Keystroke {
        Keystroke { modifiers, ..press(key) }
    }

    /// 0 label, 1 Apple, 2 disabled, 3 separator, 4 Banana, 5 Avocado
    fn entries() -> Vec<MenuEntry> {
        vec![
            MenuEntry::Label("Fruit".into()),
            MenuEntry::item("apple", "Apple", None, false),
            MenuEntry::disabled("Cherry", None, "out of season"),
            MenuEntry::Separator,
            MenuEntry::item("banana", "Banana", None, false),
            MenuEntry::item("avocado", "Avocado", None, false),
        ]
    }

    fn at(list: &MenuList) -> Option<usize> {
        list.cursor
    }

    #[core::prelude::v1::test]
    fn down_and_up_skip_rows_that_are_not_items_and_wrap() {
        let (mut list, rows) = (MenuList::default(), entries());
        assert_eq!(list.handle_key(&press("down"), &rows), MenuKey::Handled);
        assert_eq!(at(&list), Some(1), "the first key places the cursor on the first item");
        list.handle_key(&press("down"), &rows);
        assert_eq!(at(&list), Some(4), "the disabled entry and the separator are skipped");
        list.handle_key(&press("down"), &rows);
        list.handle_key(&press("down"), &rows);
        assert_eq!(at(&list), Some(1), "Down on the last item wraps to the first");
        list.handle_key(&press("up"), &rows);
        assert_eq!(at(&list), Some(5), "Up on the first item wraps to the last");
    }

    #[core::prelude::v1::test]
    fn home_and_end_go_to_the_first_and_last_item() {
        let (mut list, rows) = (MenuList::default(), entries());
        list.handle_key(&press("end"), &rows);
        assert_eq!(at(&list), Some(5));
        list.handle_key(&press("home"), &rows);
        assert_eq!(at(&list), Some(1));
    }

    #[core::prelude::v1::test]
    fn a_letter_jumps_to_the_next_item_with_that_initial_and_wraps() {
        let (mut list, rows) = (MenuList::default(), entries());
        list.handle_key(&press("a"), &rows);
        assert_eq!(at(&list), Some(1));
        list.handle_key(&press("a"), &rows);
        assert_eq!(at(&list), Some(5), "the next one after the cursor");
        list.handle_key(&press("a"), &rows);
        assert_eq!(at(&list), Some(1), "then back round");
        list.handle_key(&with("B", Modifiers::shift()), &rows);
        assert_eq!(at(&list), Some(4), "shift and case do not matter");
        assert_eq!(list.handle_key(&press("c"), &rows), MenuKey::Handled, "a disabled entry is no target, and the letter stays the menu's");
        assert_eq!(at(&list), Some(4));
    }

    #[core::prelude::v1::test]
    fn enter_picks_the_item_under_the_cursor_and_nothing_without_one() {
        let (mut list, rows) = (MenuList::default(), entries());
        assert_eq!(list.handle_key(&press("enter"), &rows), MenuKey::Handled);
        assert_eq!(at(&list), None, "Enter does not place the cursor");
        list.handle_key(&press("down"), &rows);
        list.handle_key(&press("down"), &rows);
        assert_eq!(list.handle_key(&press("enter"), &rows), MenuKey::Pick("banana".into()));
    }

    #[core::prelude::v1::test]
    fn escape_dismisses() {
        assert_eq!(MenuList::default().handle_key(&press("escape"), &entries()), MenuKey::Dismiss);
    }

    #[core::prelude::v1::test]
    fn a_modified_key_and_other_keys_are_left_to_the_owner() {
        let (mut list, rows) = (MenuList::default(), entries());
        let command = Modifiers { platform: true, ..Modifiers::default() };
        for key in [with("down", command), with("a", command), with("a", Modifiers { control: true, ..Modifiers::default() }), with("down", Modifiers::shift()), with("escape", Modifiers::shift())] {
            assert_eq!(list.handle_key(&key, &rows), MenuKey::Ignored, "{key:?}");
        }
        for key in ["tab", "left", "right", "f2"] {
            assert_eq!(list.handle_key(&press(key), &rows), MenuKey::Ignored, "{key}");
        }
        assert_eq!(at(&list), None);
    }

    #[core::prelude::v1::test]
    fn a_menu_with_no_items_takes_the_keys_and_does_nothing() {
        let (mut list, rows) = (MenuList::default(), vec![MenuEntry::Label("Empty".into())]);
        assert_eq!(list.handle_key(&press("down"), &rows), MenuKey::Handled);
        assert_eq!(list.handle_key(&press("enter"), &rows), MenuKey::Handled);
    }
}
