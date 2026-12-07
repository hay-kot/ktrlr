//! A Linear-style filter: a popover with two levels, built from the Select's
//! popover pieces. Level one lists the fields (and, once you type, matching
//! values from every field); level two lists one field's values with
//! checkboxes. The owner holds the truth (a query string, say): it hands the
//! menu plain `FilterField`s and turns each `FilterEvent::Toggle` back into its
//! own state, so the checkboxes always show what the owner has.
//!
//! The owner forwards keystrokes to `FilterMenu::handle_key` from a
//! keystroke interceptor (`App::intercept_keystrokes`), because the search
//! input binds the arrows, Enter and Esc as actions that run first.

use crate::ui::list_nav::{self, Edge, Nav, NavKey};
use crate::ui::tokens;
use std::collections::HashSet;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState};

use super::mono;
use super::select::{fuzzy_score, popover_chrome, row, search_row};
use super::{Icon, MenuAt, icon, input_style, popover, warm};
use crate::settings::{color as c, z};

const WIDTH: f32 = 280.0;
const ROW_HEIGHT: f32 = 36.0;
const ROWS_MAX: f32 = 300.0;
const POPOVER_PRIORITY: usize = 40;

/// One thing the list can be narrowed by: Status, Repository, Tag.
#[derive(Clone, Debug, PartialEq)]
pub struct FilterField {
    pub key: SharedString,
    pub label: SharedString,
    pub icon: Icon,
    pub values: Vec<FilterValue>,
}

impl FilterField {
    pub fn checked(&self) -> impl Iterator<Item = &FilterValue> {
        self.values.iter().filter(|v| v.checked)
    }
}

/// One value of a field. `count` is how many items have it.
#[derive(Clone, Debug, PartialEq)]
pub struct FilterValue {
    pub value: SharedString,
    pub label: SharedString,
    pub icon: Option<Icon>,
    pub count: usize,
    pub checked: bool,
}

pub enum FilterEvent {
    Toggle {
        field: SharedString,
        value: SharedString,
    },
    Close,
}

/// Checked values first, then the most used, then by label. `pinned` says
/// which values count as checked, so a menu can keep its order steady while
/// the person ticks boxes.
fn order(values: &[FilterValue], pinned: &[bool]) -> Vec<usize> {
    let mut at: Vec<usize> = (0..values.len()).collect();
    at.sort_by(|&a, &b| {
        let (x, y) = (&values[a], &values[b]);
        pinned[b]
            .cmp(&pinned[a])
            .then(y.count.cmp(&x.count))
            .then_with(|| x.label.to_lowercase().cmp(&y.label.to_lowercase()))
    });
    at
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Field(usize),
    /// `qualified`: shown as "Field: value", from a search on level one.
    Value {
        field: usize,
        value: usize,
        qualified: bool,
    },
}

type Pinned = HashSet<(SharedString, SharedString)>;

fn pinned_flags(field: &FilterField, pinned: &Pinned) -> Vec<bool> {
    field
        .values
        .iter()
        .map(|v| pinned.contains(&(field.key.clone(), v.value.clone())))
        .collect()
}

/// Best match first; equal scores keep their order.
fn best_first<T>(mut scored: Vec<(f32, T)>) -> Vec<T> {
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, t)| t).collect()
}

/// The rows to show: a field's values on level two, else the fields, and
/// with a query the matching fields followed by the matching values.
fn rows(fields: &[FilterField], level: Option<&str>, query: &str, pinned: &Pinned) -> Vec<Row> {
    if let Some(f) = level.and_then(|key| fields.iter().position(|f| f.key == key)) {
        let flags = pinned_flags(&fields[f], pinned);
        let found = order(&fields[f].values, &flags)
            .into_iter()
            .filter_map(|v| {
                if query.is_empty() {
                    Some((0.0, v))
                } else {
                    fuzzy_score(query, &fields[f].values[v].label).map(|s| (s, v))
                }
            });
        return best_first(found.collect())
            .into_iter()
            .map(|value| Row::Value {
                field: f,
                value,
                qualified: false,
            })
            .collect();
    }
    if query.is_empty() {
        return (0..fields.len()).map(Row::Field).collect();
    }
    let matching_fields = best_first(
        fields
            .iter()
            .enumerate()
            .filter_map(|(i, f)| fuzzy_score(query, &f.label).map(|s| (s, Row::Field(i))))
            .collect(),
    );
    let mut matching_values = Vec::new();
    for (f, field) in fields.iter().enumerate() {
        for value in order(&field.values, &pinned_flags(field, pinned)) {
            if let Some(score) = fuzzy_score(query, &field.values[value].label) {
                matching_values.push((
                    score,
                    Row::Value {
                        field: f,
                        value,
                        qualified: true,
                    },
                ));
            }
        }
    }
    matching_fields
        .into_iter()
        .chain(best_first(matching_values))
        .collect()
}

enum Look {
    Field {
        icon: Icon,
        label: SharedString,
        hint: Option<SharedString>,
    },
    Value {
        icon: Option<Icon>,
        label: SharedString,
        count: usize,
        checked: bool,
    },
}

struct RowView {
    row: Row,
    look: Look,
}

pub struct FilterMenu {
    id: SharedString,
    fields: Vec<FilterField>,
    open: bool,
    at: MenuAt,
    /// The field whose values show; None is the list of fields.
    level: Option<SharedString>,
    /// What was checked when this level opened. Ordering follows it, so a
    /// ticked row does not jump while the cursor is on it.
    pinned: Pinned,
    search: Entity<InputState>,
    cursor: usize,
    scroll: UniformListScrollHandle,
    _search_changes: Subscription,
}

impl EventEmitter<FilterEvent> for FilterMenu {}

impl FilterMenu {
    pub fn new(id: impl Into<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter by..."));
        let changes = cx.subscribe_in(&search, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                this.cursor = 0;
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
        });
        FilterMenu {
            id: id.into(),
            fields: Vec::new(),
            open: false,
            at: MenuAt::Pointer(Point::default()),
            level: None,
            pinned: Pinned::new(),
            search,
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
            _search_changes: changes,
        }
    }

    /// Replaces the fields; the menu redraws only when they differ.
    pub fn set_fields(&mut self, fields: Vec<FilterField>, cx: &mut Context<Self>) {
        if self.fields == fields {
            return;
        }
        self.fields = fields;
        if self
            .level
            .as_ref()
            .is_some_and(|key| !self.fields.iter().any(|f| &f.key == key))
        {
            self.level = None;
        }
        cx.notify();
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The search box has the keyboard.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.search.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Opens below `at`; `field` skips the list of fields and shows its values.
    pub fn open(
        &mut self,
        at: MenuAt,
        field: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = true;
        self.at = at;
        self.enter(
            field
                .and_then(|key| self.fields.iter().find(|f| f.key == key))
                .map(|f| f.key.clone()),
            window,
            cx,
        );
        self.search.update(cx, |s, cx| s.focus(window, cx));
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.level = None;
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        cx.emit(FilterEvent::Close);
        cx.notify();
    }

    fn enter(&mut self, level: Option<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = match level
            .as_ref()
            .and_then(|key| self.fields.iter().find(|f| &f.key == key))
        {
            Some(field) => format!("Search {}", field.label.to_lowercase()),
            None => "Filter by...".to_owned(),
        };
        self.level = level;
        self.pinned = self
            .fields
            .iter()
            .flat_map(|f| f.checked().map(|v| (f.key.clone(), v.value.clone())))
            .collect();
        self.cursor = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.search.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.set_placeholder(placeholder, window, cx);
        });
        cx.notify();
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_owned()
    }

    fn rows(&self, cx: &App) -> Vec<Row> {
        rows(
            &self.fields,
            self.level.as_deref(),
            &self.query(cx),
            &self.pinned,
        )
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let key = if by < 0 { NavKey::Up } else { NavKey::Down };
        let Nav::Move(to) = list_nav::step(
            Some(self.cursor),
            key,
            &list_nav::flat(self.rows(cx).len()),
            list_nav::PAGE,
            Edge::Wrap,
        ) else {
            return;
        };
        self.cursor = to;
        self.scroll
            .scroll_to_item(self.cursor, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn activate(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        match row {
            Row::Field(f) => {
                let key = self.fields[f].key.clone();
                self.enter(Some(key), window, cx);
            }
            Row::Value { field, value, .. } => {
                let (field, value) = (&self.fields[field], &self.fields[field].values[value]);
                cx.emit(FilterEvent::Toggle {
                    field: field.key.clone(),
                    value: value.value.clone(),
                });
                cx.notify();
            }
        }
    }

    /// Esc, and the back chevron: level two to level one, then closed.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.level.is_some() {
            self.enter(None, window, cx);
        } else {
            self.close(window, cx);
        }
    }

    /// Handles a key press if it is the menu's; false means it is not (typing,
    /// shortcuts, or the menu is closed), so the owner or the input may act.
    pub fn handle_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = keystroke.modifiers;
        if !self.open || m.platform || m.control || m.alt || m.function {
            return false;
        }
        let at = self.rows(cx).get(self.cursor).copied();
        match keystroke.key.as_str() {
            "escape" => self.back(window, cx),
            "up" => self.step(-1, cx),
            "down" => self.step(1, cx),
            "enter" => {
                if let Some(row) = at {
                    self.activate(row, window, cx);
                }
            }
            "space" if self.query(cx).is_empty() && matches!(at, Some(Row::Value { .. })) => {
                self.activate(at.expect("matched a row"), window, cx)
            }
            _ => return false,
        }
        true
    }

    fn view(&self, row: Row) -> RowView {
        let look = match row {
            Row::Field(f) => {
                let field = &self.fields[f];
                let picked = field.checked().count();
                Look::Field {
                    icon: field.icon,
                    label: field.label.clone(),
                    hint: (picked > 0).then(|| format!("{picked} selected").into()),
                }
            }
            Row::Value {
                field,
                value,
                qualified,
            } => {
                let (field, value) = (&self.fields[field], &self.fields[field].values[value]);
                let label = if qualified {
                    format!("{}: {}", field.label, value.label).into()
                } else {
                    value.label.clone()
                };
                Look::Value {
                    icon: value.icon,
                    label,
                    count: value.count,
                    checked: value.checked,
                }
            }
        };
        RowView { row, look }
    }

    #[cfg(test)]
    pub(crate) fn row_labels(&self, cx: &App) -> Vec<String> {
        self.rows(cx)
            .into_iter()
            .map(|row| match self.view(row).look {
                Look::Field { label, .. } => label.to_string(),
                Look::Value { label, .. } => label.to_string(),
            })
            .collect()
    }
}

pub fn checkbox(checked: bool) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(z(15.0))
        .rounded(z(tokens::radius::SM))
        .border_1()
        .border_color(if checked { warm() } else { c("ring") })
        .when(checked, |d| d.child(icon(Icon::Check, 11.0, warm())))
}

fn row_element(
    menu: &Entity<FilterMenu>,
    id: &SharedString,
    index: usize,
    view: &RowView,
    at: bool,
) -> Stateful<Div> {
    let (target, row_kind) = (menu.clone(), view.row);
    let selector = format!("{id}-row-{index}");
    let frame = row((id.clone(), index), at, true)
        .w_full()
        .h(z(ROW_HEIGHT))
        .cursor_pointer()
        .debug_selector(move || selector)
        .on_click(move |_, window, cx| {
            target.update(cx, |this, cx| this.activate(row_kind, window, cx))
        });
    let label = |text: &SharedString| {
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(z(tokens::text::FIELD))
            .text_color(c("foreground"))
            .child(text.clone())
    };
    match &view.look {
        Look::Field {
            icon: glyph,
            label: text,
            hint,
        } => frame
            .child(icon(*glyph, 15.0, c("muted")))
            .child(label(text))
            .when_some(hint.clone(), |d, hint| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(z(tokens::text::CAPTION))
                        .text_color(c("dim"))
                        .child(hint),
                )
            })
            .child(icon(Icon::ChevronRight, 14.0, c("dim"))),
        Look::Value {
            icon: glyph,
            label: text,
            count,
            checked,
        } => frame
            .child(checkbox(*checked))
            .when_some(*glyph, |d, kind| d.child(icon(kind, 15.0, c("muted"))))
            .child(label(text))
            .child(
                div()
                    .flex_none()
                    .text_size(z(tokens::text::CAPTION))
                    .font_family(mono())
                    .text_color(c("dim"))
                    .child(count.to_string()),
            ),
    }
}

impl Render for FilterMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().absolute().size_0();
        if !self.open {
            return root;
        }
        self.search
            .update(cx, |s, _| s.set_editor_style(input_style()));
        let views: Rc<Vec<RowView>> = Rc::new(
            self.rows(cx)
                .into_iter()
                .map(|row| self.view(row))
                .collect(),
        );
        let count = views.len();
        let cursor = self.cursor.min(count.saturating_sub(1));
        let menu = cx.entity();
        let id = self.id.clone();
        let list = uniform_list(SharedString::from(format!("{id}-rows")), count, {
            let (menu, id, views) = (menu.clone(), id.clone(), views.clone());
            move |range, _, _| {
                range
                    .map(|i| row_element(&menu, &id, i, &views[i], i == cursor))
                    .collect::<Vec<_>>()
            }
        })
        .track_scroll(&self.scroll)
        .w_full()
        .h((z(ROW_HEIGHT) * count as f32).min(z(ROWS_MAX)));
        let body = if count == 0 {
            div()
                .px(z(10.0))
                .py(z(12.0))
                .text_size(z(tokens::text::BODY))
                .text_color(c("dim"))
                .child("No matches")
                .into_any_element()
        } else {
            div().p(z(6.0)).child(list).into_any_element()
        };
        let header = self
            .level
            .as_ref()
            .and_then(|key| self.fields.iter().find(|f| &f.key == key))
            .map(|field| {
                let back = menu.clone();
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(z(8.0))
                    .h(z(40.0))
                    .px(z(8.0))
                    .border_b_1()
                    .border_color(c("border"))
                    .text_size(z(tokens::text::FIELD))
                    .child(
                        div()
                            .id(SharedString::from(format!("{id}-back")))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(z(24.0))
                            .rounded(z(tokens::radius::MD))
                            .cursor_pointer()
                            .hover(|s| s.bg(c("hover")))
                            .child(icon(Icon::ChevronLeft, 14.0, c("muted")))
                            .on_click(move |_, window, cx| {
                                back.update(cx, |this, cx| this.back(window, cx))
                            }),
                    )
                    .child(icon(field.icon, 14.0, c("muted")))
                    .child(div().text_color(c("foreground")).child(field.label.clone()))
            });
        let ignore = match self.at {
            MenuAt::Below(button) => Some(button),
            MenuAt::Pointer(_) => None,
        };
        let popover = popover_chrome(SharedString::from(format!("{id}-popover")))
            .w(z(WIDTH))
            .on_mouse_down_out(
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if !ignore.is_some_and(|button| button.contains(&event.position)) {
                        this.close(window, cx);
                    }
                }),
            )
            .children(header)
            .child(search_row(&self.search))
            .child(body);
        root.child(deferred(popover::place(self.at).child(popover)).with_priority(POPOVER_PRIORITY))
    }
}

/// A window with one menu and its events, for tests here and in owners.
#[cfg(test)]
pub(crate) mod harness {
    use super::{FilterEvent, FilterField, FilterMenu};
    use crate::ui::MenuAt;
    use gpui::{
        AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, div, point, px, size,
    };
    use std::cell::RefCell;
    use std::rc::Rc;

    pub(crate) struct Host(Entity<FilterMenu>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    pub(crate) fn host(
        cx: &mut TestAppContext,
        fields: Vec<FilterField>,
    ) -> (
        Entity<FilterMenu>,
        Rc<RefCell<Vec<String>>>,
        &mut VisualTestContext,
    ) {
        cx.update(ktrlr_shell::init);
        let events = Rc::new(RefCell::new(Vec::new()));
        let (host, cx) = cx.add_window_view(|window, cx| {
            let menu = cx.new(|cx| FilterMenu::new("test-filter", window, cx));
            menu.update(cx, |m, cx| m.set_fields(fields, cx));
            let log = events.clone();
            cx.subscribe(&menu, move |_, _, event: &FilterEvent, _| {
                log.borrow_mut().push(match event {
                    FilterEvent::Toggle { field, value } => format!("toggle {field}:{value}"),
                    FilterEvent::Close => "close".to_owned(),
                });
            })
            .detach();
            let forward = menu.clone();
            cx.intercept_keystrokes(move |event, window, cx| {
                if forward.update(cx, |m, cx| m.handle_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                }
            })
            .detach();
            Host(menu)
        });
        let menu = cx.read(|cx| host.read(cx).0.clone());
        (menu, events, cx)
    }

    pub(crate) fn below_button() -> MenuAt {
        MenuAt::Below(Bounds::new(
            point(px(20.0), px(20.0)),
            size(px(60.0), px(28.0)),
        ))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::harness::{below_button, host};
    use super::{FilterField, FilterValue, Icon, Pinned, order, rows};
    use gpui::TestAppContext;

    fn value(name: &str, count: usize, checked: bool) -> FilterValue {
        FilterValue {
            value: name.to_lowercase().into(),
            label: name.into(),
            icon: None,
            count,
            checked,
        }
    }

    fn field(key: &str, values: Vec<FilterValue>) -> FilterField {
        FilterField {
            key: key.into(),
            label: key.to_uppercase().into(),
            icon: Icon::Tag,
            values,
        }
    }

    fn labels(values: &[FilterValue], order: Vec<usize>) -> Vec<&str> {
        order
            .into_iter()
            .map(|i| values[i].label.as_ref())
            .collect()
    }

    #[test]
    fn values_list_checked_first_then_most_used_then_by_label() {
        let values = vec![
            value("b", 5, false),
            value("a", 5, false),
            value("rare", 1, true),
            value("busy", 90, false),
            value("also", 1, true),
        ];
        let checked: Vec<bool> = values.iter().map(|v| v.checked).collect();
        assert_eq!(
            labels(&values, order(&values, &checked)),
            ["also", "rare", "busy", "a", "b"]
        );
    }

    #[test]
    fn a_search_on_level_one_finds_fields_and_values() {
        let fields = vec![
            field(
                "status",
                vec![value("Open", 3, false), value("Done", 1, false)],
            ),
            field(
                "repo",
                vec![
                    value("hay-kot/ktrlr", 9, false),
                    value("hay-kot/other", 2, false),
                ],
            ),
        ];
        let pinned = Pinned::new();
        assert_eq!(
            rows(&fields, None, "", &pinned),
            [super::Row::Field(0), super::Row::Field(1)]
        );
        let found = rows(&fields, None, "stat", &pinned);
        assert_eq!(found, [super::Row::Field(0)]);
        let found = rows(&fields, None, "ktrlr", &pinned);
        assert_eq!(
            found,
            [super::Row::Value {
                field: 1,
                value: 0,
                qualified: true
            }]
        );
        let found = rows(&fields, None, "o", &pinned);
        assert!(
            found.iter().any(|r| matches!(r, super::Row::Field(1)))
                && found
                    .iter()
                    .any(|r| matches!(r, super::Row::Value { field: 0, .. })),
            "{found:?}"
        );
        assert_eq!(
            rows(&fields, Some("repo"), "other", &pinned),
            [super::Row::Value {
                field: 1,
                value: 1,
                qualified: false
            }]
        );
    }

    #[gpui::test]
    fn the_keyboard_walks_both_levels(cx: &mut TestAppContext) {
        let fields = vec![
            field(
                "status",
                vec![value("Open", 3, false), value("Done", 1, false)],
            ),
            field("repo", vec![value("a", 2, false)]),
        ];
        let (menu, events, cx) = host(cx, fields);
        cx.update(|window, app| menu.update(app, |m, cx| m.open(below_button(), None, window, cx)));
        cx.run_until_parked();
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| menu.read(cx).level.clone()).as_deref(),
            Some("repo"),
            "Down moves to the second field and Enter enters it"
        );
        cx.simulate_keystrokes("space");
        assert_eq!(
            *events.borrow(),
            ["toggle repo:a"],
            "Space toggles the value under the cursor"
        );
        assert!(
            cx.read(|cx| menu.read(cx).is_open()),
            "a toggle keeps the menu open"
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| menu.read(cx).level.clone()),
            None,
            "Esc goes back to level one"
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!cx.read(|cx| menu.read(cx).is_open()));
        assert_eq!(events.borrow().last().map(String::as_str), Some("close"));
    }

    #[gpui::test]
    fn space_types_once_there_is_a_query(cx: &mut TestAppContext) {
        let (menu, events, cx) = host(cx, vec![field("tag", vec![value("one two", 1, false)])]);
        cx.update(|window, app| {
            menu.update(app, |m, cx| m.open(below_button(), Some("tag"), window, cx))
        });
        cx.run_until_parked();
        cx.simulate_input("one");
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
        assert!(events.borrow().is_empty());
        assert_eq!(cx.read(|cx| menu.read(cx).query(cx)), "one");
    }
}
