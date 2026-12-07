use crate::ui::list_nav::{self, Edge, Nav, NavKey};
use crate::ui::tokens;
use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Input, InputEvent, InputState};

use super::{Icon, MenuAt, icon, input_style, popover, program_mark, warm};
use crate::settings::{color as c, z};

/// Above the dialog the select sits in.
pub(crate) const POPOVER_PRIORITY: usize = 40;
const TRIGGER_HEIGHT: f32 = 40.0;
const COMPACT_TRIGGER_HEIGHT: f32 = 28.0;
const ITEM_ICON: f32 = 15.0;
const SEARCH_HEIGHT: f32 = 40.0;
const GROUP_HEADER_HEIGHT: f32 = 24.0;
const ROWS_MAX: f32 = 300.0;
const ROWS_MIN: f32 = 80.0;

/// One choice. `value` identifies it to the owner; `detail` is a quiet second
/// line in the popover; `hint` is a quiet caption at the row's right end;
/// `tip` shows on hover; `keywords` are matched by the search but not shown. A
/// disabled item shows its `note` and cannot be picked. `group` puts a quiet header
/// above the first item of a run of items that share it; items with no group show none.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectItem {
    pub value: SharedString,
    pub label: SharedString,
    pub detail: Option<SharedString>,
    pub hint: Option<SharedString>,
    pub tip: Option<SharedString>,
    pub keywords: Vec<SharedString>,
    pub icon: Option<Icon>,
    /// A program's mark from the programs table (`path`, `tint`). It takes the place of `icon`.
    pub program_icon: Option<(SharedString, bool)>,
    pub note: Option<SharedString>,
    pub disabled: bool,
    pub group: Option<SharedString>,
}

impl SelectItem {
    pub fn new(value: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        SelectItem {
            value: value.into(),
            label: label.into(),
            detail: None,
            hint: None,
            tip: None,
            keywords: Vec::new(),
            icon: None,
            program_icon: None,
            note: None,
            disabled: false,
            group: None,
        }
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn group(mut self, group: impl Into<SharedString>) -> Self {
        self.group = Some(group.into());
        self
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn tip(mut self, tip: impl Into<SharedString>) -> Self {
        self.tip = Some(tip.into());
        self
    }

    pub fn keywords(mut self, keywords: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        self.keywords = keywords.into_iter().map(Into::into).collect();
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn program_icon(mut self, path: impl Into<SharedString>, tint: bool) -> Self {
        self.program_icon = Some((path.into(), tint));
        self
    }

    /// The mark in front of the label: the program's own, else the built-in icon.
    fn mark(&self) -> Option<AnyElement> {
        match &self.program_icon {
            Some((path, tint)) => Some(program_mark(path, *tint, ITEM_ICON, c("foreground"))),
            None => self
                .icon
                .map(|kind| icon(kind, ITEM_ICON, c("muted")).into_any_element()),
        }
    }

    pub fn disabled(mut self, note: impl Into<SharedString>) -> Self {
        self.note = Some(note.into());
        self.disabled = true;
        self
    }
}

/// Emitted when the person picks an item.
pub enum SelectEvent {
    Change(SelectItem),
}

type Filter = Rc<dyn Fn(&str, &[SelectItem]) -> Vec<SelectItem>>;

/// A closed select: the chosen item (or a placeholder) with a chevron. It opens
/// a popover list on click, Enter, Space or the arrow keys; on a searchable
/// select, typing while it has the keyboard opens the popover with that text
/// as the query. In the popover the arrows move, Enter picks, Esc closes (and
/// returns the keyboard to the control). Tab is left to the form, which
/// should call `close` when it moves focus away.
///
/// The owner forwards keystrokes to `handle_key` from a keystroke interceptor
/// (`App::intercept_keystrokes`), not from a key listener: the search input
/// binds the arrows and Esc as actions, and those run before any listener.
pub struct Select {
    id: SharedString,
    items: Vec<SelectItem>,
    selected: Option<SelectItem>,
    leading: Option<Icon>,
    placeholder: SharedString,
    empty: SharedString,
    searchable: bool,
    /// The control is shorter, for a form row beside a text field.
    compact: bool,
    /// Why the whole control cannot be used now; it stays, faded, with this as its tooltip.
    disabled: Option<SharedString>,
    filter: Filter,
    focus: FocusHandle,
    search: Entity<InputState>,
    open: bool,
    at: usize,
    scroll: ScrollHandle,
    trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    _search_changes: Subscription,
}

impl EventEmitter<SelectEvent> for Select {}

impl Select {
    pub fn new(id: impl Into<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let changes = cx.subscribe_in(&search, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                this.at = 0;
                cx.notify();
            }
        });
        Select {
            id: id.into(),
            items: Vec::new(),
            selected: None,
            leading: None,
            placeholder: "Select".into(),
            empty: "Nothing to pick".into(),
            searchable: false,
            compact: false,
            disabled: None,
            filter: Rc::new(fuzzy_filter),
            focus: cx.focus_handle(),
            search,
            open: false,
            at: 0,
            scroll: ScrollHandle::new(),
            trigger_bounds: Rc::new(Cell::new(Bounds::default())),
            _search_changes: changes,
        }
    }

    pub fn set_items(&mut self, items: Vec<SelectItem>, cx: &mut Context<Self>) {
        self.items = items;
        cx.notify();
    }

    pub fn selected(&self) -> Option<&SelectItem> {
        self.selected.as_ref()
    }

    /// Sets the chosen item without emitting `Change`. It need not be in `items`
    /// (a pasted remote is not).
    pub fn set_selected(&mut self, item: Option<SelectItem>, cx: &mut Context<Self>) {
        self.selected = item;
        cx.notify();
    }

    pub fn set_leading_icon(&mut self, icon: Option<Icon>) {
        self.leading = icon;
    }

    pub fn set_placeholder(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.placeholder = text.into();
        cx.notify();
    }

    /// What the popover says when no item shows.
    pub fn set_empty_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.empty = text.into();
        cx.notify();
    }

    /// Adds a search box to the popover. `filter` turns the query and all items
    /// into the rows to show, best first; the default is `fuzzy_filter`.
    pub fn searchable(
        &mut self,
        placeholder: impl Into<SharedString>,
        filter: Option<Filter>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.searchable = true;
        let placeholder = placeholder.into();
        self.search
            .update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
        if let Some(filter) = filter {
            self.filter = filter;
        }
    }

    pub fn set_compact(&mut self, compact: bool) {
        self.compact = compact;
    }

    /// Fades the control and closes its popover; `why` is the tooltip. `None` makes it usable again.
    pub fn set_disabled(&mut self, why: Option<SharedString>, cx: &mut Context<Self>) {
        if self.disabled == why {
            return;
        }
        self.disabled = why;
        self.open = false;
        cx.notify();
    }

    fn trigger_height(&self) -> f32 {
        if self.compact {
            COMPACT_TRIGGER_HEIGHT
        } else {
            TRIGGER_HEIGHT
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// The control or its search box has the keyboard.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.is_focused(window) || self.search.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Opens the popover; `query` starts the search (the key that was typed).
    pub fn open(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled.is_some() {
            return;
        }
        self.open = true;
        if self.searchable {
            let query = query.to_owned();
            self.search
                .update(cx, |s, cx| s.set_value(query, window, cx));
            self.search.update(cx, |s, cx| s.focus(window, cx));
        }
        let rows = self.rows(cx);
        self.at = if query.is_empty() {
            self.selected
                .as_ref()
                .and_then(|s| rows.iter().position(|r| r.value == s.value))
                .unwrap_or(0)
        } else {
            0
        };
        self.scroll.scroll_to_item(scroll_index(&rows, self.at));
        cx.notify();
    }

    /// Closes the popover and returns the keyboard to the control.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        if self.searchable {
            self.search.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn rows(&self, cx: &App) -> Vec<SelectItem> {
        let query = if self.searchable {
            self.search.read(cx).value()
        } else {
            SharedString::default()
        };
        (self.filter)(query.trim(), &self.items)
    }

    fn pick(&mut self, item: SelectItem, window: &mut Window, cx: &mut Context<Self>) {
        if item.disabled {
            return;
        }
        self.selected = Some(item.clone());
        self.close(window, cx);
        cx.emit(SelectEvent::Change(item));
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let key = if by < 0 { NavKey::Up } else { NavKey::Down };
        let Nav::Move(to) = list_nav::step(
            Some(self.at),
            key,
            &list_nav::flat(rows.len()),
            list_nav::PAGE,
            Edge::Wrap,
        ) else {
            return;
        };
        self.at = to;
        self.scroll.scroll_to_item(scroll_index(&rows, self.at));
        cx.notify();
    }

    /// Handles a key press if it is this select's; false means it is not (Esc
    /// on a closed select, Tab, shortcuts), so the owner may act on it.
    pub fn handle_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.disabled.is_some() || !self.has_focus(window, cx) {
            return false;
        }
        let m = keystroke.modifiers;
        let plain = !m.platform && !m.control && !m.alt && !m.function;
        if !plain {
            return false;
        }
        let key = keystroke.key.as_str();
        if self.open {
            match key {
                "escape" => self.close(window, cx),
                "up" => self.step(-1, cx),
                "down" => self.step(1, cx),
                "enter" => {
                    if let Some(item) = self.rows(cx).get(self.at).cloned() {
                        self.pick(item, window, cx);
                    }
                }
                _ => return false,
            }
            return true;
        }
        if !self.focus.is_focused(window) {
            return false;
        }
        match key {
            "enter" | "space" | "up" | "down" => self.open("", window, cx),
            _ => match keystroke.key_char.as_deref() {
                Some(text)
                    if self.searchable
                        && text.chars().count() == 1
                        && !text.chars().all(char::is_control) =>
                {
                    self.open(text, window, cx)
                }
                _ => return false,
            },
        }
        true
    }
}

impl Render for Select {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.search
            .update(cx, |s, _| s.set_editor_style(input_style()));
        let focused = self.open || self.has_focus(window, cx);
        let bounds = self.trigger_bounds.clone();
        let cell = bounds.clone();
        let shown = self.selected.as_ref().map(|s| s.label.clone());
        let trigger = div()
            .id(self.id.clone())
            .debug_selector(|| self.id.to_string())
            .track_focus(&self.focus)
            .relative()
            .flex()
            .items_center()
            .gap(z(if self.compact { 6.0 } else { 10.0 }))
            .h(z(self.trigger_height()))
            .px(z(if self.compact { 9.0 } else { 12.0 }))
            .rounded(z(if self.compact { 7.0 } else { 10.0 }))
            .border_1()
            .border_color(super::form::ring(focused))
            .bg(c("canvas"))
            .text_size(z(if self.compact { 12.5 } else { 13.0 }))
            .when(self.disabled.is_none(), |d| d.cursor_pointer())
            .when_some(self.disabled.clone(), |d, why| {
                d.opacity(tokens::fade::DISABLED)
                    .tooltip(move |_, cx| cx.new(|_| super::Tip(why.clone())).into())
            })
            .on_click(cx.listener(|this, _, window, cx| {
                if this.open {
                    this.close(window, cx);
                } else {
                    this.open("", window, cx);
                }
            }))
            .when_some(self.leading, |d, kind| {
                d.child(icon(kind, 15.0, c("muted")))
            })
            // Once any item carries a program mark the closed control shows the chosen item's mark,
            // so picking Custom does not shift the label.
            .when_some(
                self.selected
                    .as_ref()
                    .filter(|_| self.items.iter().any(|i| i.program_icon.is_some()))
                    .and_then(SelectItem::mark),
                |d, mark| d.child(mark),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(if shown.is_some() {
                        c("foreground")
                    } else {
                        c("dim")
                    })
                    .child(shown.unwrap_or_else(|| self.placeholder.clone())),
            )
            .child(icon(Icon::ChevronDown, 15.0, c("muted")));
        // Measured on the wrapper, not the trigger: a canvas inside the trigger covers only its padding box, 2 px short of the border.
        div()
            .relative()
            .w_full()
            .child(
                canvas(move |b, _, _| cell.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(trigger)
            .when(self.open, |d| d.child(self.popover(bounds, window, cx)))
    }
}

impl Select {
    fn popover(
        &self,
        trigger: Rc<Cell<Bounds<Pixels>>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let rows = self.rows(cx);
        let button = trigger.get();
        let search = if self.searchable {
            z(SEARCH_HEIGHT)
        } else {
            px(0.0)
        };
        let rows_max = (popover::room(
            z(ROWS_MAX) + search,
            window.viewport_size(),
            Some(button),
            None,
        ) - search)
            .max(z(ROWS_MIN));
        let chosen = self.selected.as_ref().map(|s| s.value.clone());
        let headers = group_headers(&rows);
        let body = if rows.is_empty() {
            div()
                .px(z(10.0))
                .py(z(12.0))
                .text_size(z(tokens::text::BODY))
                .text_color(c("dim"))
                .child(self.empty.clone())
                .into_any_element()
        } else {
            div()
                .id(SharedString::from(format!("{}-rows", self.id)))
                .flex()
                .flex_col()
                .gap(z(2.0))
                .max_h(rows_max)
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .p(z(6.0))
                .children(rows.into_iter().zip(headers).enumerate().flat_map(
                    |(i, (item, header))| {
                        let selected = chosen.as_ref() == Some(&item.value);
                        let pick = item.clone();
                        let header = header.map(|group| group_header(i, group));
                        let item_row = row(("select-row", i), i == self.at, !item.disabled)
                            .when(!item.disabled, |d| {
                                d.cursor_pointer().on_click(cx.listener(
                                    move |this, _, window, cx| this.pick(pick.clone(), window, cx),
                                ))
                            })
                            .when(item.disabled, |d| d.opacity(tokens::fade::DISABLED))
                            .when_some(item.mark(), |d, mark| d.child(mark))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(z(2.0))
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(z(tokens::text::FIELD))
                                            .line_height(z(17.0))
                                            .text_color(c("foreground"))
                                            .child(item.label.clone()),
                                    )
                                    .when_some(item.detail.clone(), |d, detail| {
                                        d.child(
                                            div()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .text_size(z(tokens::text::CAPTION))
                                                .line_height(z(14.0))
                                                .text_color(c("dim"))
                                                .opacity(0.8)
                                                .child(detail),
                                        )
                                    }),
                            )
                            .when_some(item.hint.clone(), |d, hint| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .max_w(relative(0.4))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(z(tokens::text::DETAIL))
                                        .text_color(c("dim"))
                                        .child(hint),
                                )
                            })
                            .when_some(item.tip.clone(), |d, tip| {
                                d.tooltip(move |_, cx| cx.new(|_| super::Tip(tip.clone())).into())
                            })
                            .when_some(item.note.clone(), |d, note| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(z(tokens::text::CAPTION))
                                        .text_color(c("dim"))
                                        .child(note),
                                )
                            })
                            .when(selected, |d| d.child(icon(Icon::Check, 14.0, warm())))
                            .into_any_element();
                        header.into_iter().chain(Some(item_row))
                    },
                ))
                .into_any_element()
        };
        deferred(
            popover::place(MenuAt::Below(button)).child(
                popover_chrome(SharedString::from(format!("{}-popover", self.id)))
                    .debug_selector(|| format!("{}-popover", self.id))
                    .w(button.size.width)
                    .on_mouse_down_out(cx.listener(
                        move |this, event: &MouseDownEvent, window, cx| {
                            if !trigger.get().contains(&event.position) {
                                this.close(window, cx);
                            }
                        },
                    ))
                    .when(self.searchable, |d| d.child(search_row(&self.search)))
                    .child(body),
            ),
        )
        .with_priority(POPOVER_PRIORITY)
    }
}

/// The header each row starts a group with: the row's group when the row before it has another one.
/// It follows the rows as shown, so a search that reorders them keeps a header only above rows it shows.
fn group_headers(rows: &[SelectItem]) -> Vec<Option<SharedString>> {
    let mut previous: Option<&SharedString> = None;
    rows.iter()
        .map(|item| {
            let header = item.group.clone().filter(|group| previous != Some(group));
            previous = item.group.as_ref();
            header
        })
        .collect()
}

/// Where row `at` sits among the list's children, which also hold the headers before it.
fn scroll_index(rows: &[SelectItem], at: usize) -> usize {
    at + group_headers(rows).iter().take(at + 1).flatten().count()
}

fn group_header(before_row: usize, group: SharedString) -> AnyElement {
    div()
        .id(("select-group", before_row))
        .flex()
        .flex_none()
        .items_center()
        .h(z(GROUP_HEADER_HEIGHT))
        .px(z(10.0))
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("dim"))
        .child(group)
        .into_any_element()
}

/// The box every popover list sits in: border, fill, rounded corners and the
/// two shadows. The caller places it and fills it.
pub(crate) fn popover_chrome(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .occlude()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(z(tokens::radius::XL))
        .border_1()
        .border_color(c("ring"))
        .bg(c("popover"))
        .shadow(vec![
            BoxShadow {
                color: c("shadow"),
                offset: point(px(0.0), px(12.0)),
                blur_radius: px(32.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: Hsla {
                    a: c("shadow").a * 0.6,
                    ..c("shadow")
                },
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(6.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ])
}

/// The popover's search row: a magnifier and the input.
pub(super) fn search_row(input: &Entity<InputState>) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(z(8.0))
        .h(z(SEARCH_HEIGHT))
        .px(z(12.0))
        .border_b_1()
        .border_color(c("border"))
        .text_size(z(tokens::text::FIELD))
        .child(icon(Icon::Search, 14.0, c("dim")))
        .child(div().flex_1().min_w_0().child(Input::new(input)))
}

/// One row of a popover list. `at` is the keyboard's row and wears `selected`,
/// as in every menu; the others take the lighter `hover` under the pointer when
/// `hoverable`.
pub(crate) fn row(id: impl Into<ElementId>, at: bool, hoverable: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(z(10.0))
        .min_h(z(36.0))
        .px(z(10.0))
        .py(z(7.0))
        .rounded(z(tokens::radius::CONTROL))
        .when(at, |d| d.bg(c("selected")))
        .when(!at && hoverable, |d| d.hover(|s| s.bg(c("hover"))))
}

/// Scores how well `query` matches `text` as a fuzzy subsequence: word starts
/// and runs count more, long gaps less. None: no match. The palette's scorer.
pub fn fuzzy_score(query: &str, text: &str) -> Option<f32> {
    let text: Vec<char> = text.to_lowercase().chars().collect();
    let (mut score, mut at, mut run, mut hits) = (0.0_f32, 0_usize, 0_u32, 0_u32);
    for ch in query.to_lowercase().chars() {
        let i = at + text.get(at..)?.iter().position(|t| *t == ch)?;
        let start = i == 0 || matches!(text[i - 1], ' ' | '\t' | ':' | '.' | '-' | '_' | '/');
        run = if i == at && hits > 0 { run + 1 } else { 0 };
        score +=
            1.0 + if start { 6.0 } else { 0.0 } + run as f32 * 3.0 - (i - at).min(6) as f32 * 0.3;
        hits += 1;
        at = i + 1;
    }
    Some(score - text.len() as f32 * 0.02)
}

/// The default search: every item for an empty query, else the ones whose
/// label, detail, hint or keywords match, best first. A match in the label beats one
/// in the other fields.
pub fn fuzzy_filter(query: &str, items: &[SelectItem]) -> Vec<SelectItem> {
    if query.is_empty() {
        return items.to_vec();
    }
    let mut scored: Vec<(f32, &SelectItem)> = items
        .iter()
        .filter_map(|item| {
            let label = fuzzy_score(query, &item.label);
            let others = item
                .detail
                .iter()
                .chain(&item.hint)
                .chain(&item.keywords)
                .filter_map(|text| fuzzy_score(query, text))
                .map(|s| s - 1000.0)
                .reduce(f32::max);
            label
                .into_iter()
                .chain(others)
                .reduce(f32::max)
                .map(|score| (score, item))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, item)| item.clone()).collect()
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{SelectItem, fuzzy_filter, fuzzy_score, group_headers, scroll_index};
    use gpui::px;

    fn item(value: &str, label: &str) -> SelectItem {
        SelectItem::new(value, label)
    }

    #[test]
    fn fuzzy_matches_subsequences_and_prefers_word_starts() {
        assert!(fuzzy_score("ktl", "ktrlr").is_some());
        assert!(fuzzy_score("zz", "ktrlr").is_none());
        assert!(fuzzy_score("kt", "ktrlr").unwrap() > fuzzy_score("kt", "work-tool").unwrap());
    }

    #[test]
    fn an_empty_query_keeps_every_item_in_order() {
        let items = vec![item("a", "alpha"), item("b", "beta")];
        assert_eq!(fuzzy_filter("", &items), items);
    }

    #[test]
    fn label_matches_rank_above_detail_matches() {
        let items = vec![
            item("far", "other").detail("/code/app"),
            item("near", "app"),
        ];
        let found = fuzzy_filter("app", &items);
        assert_eq!(
            found.iter().map(|i| i.value.as_ref()).collect::<Vec<_>>(),
            ["near", "far"]
        );
        assert!(fuzzy_filter("nomatch", &items).is_empty());
    }

    fn headers(items: &[SelectItem]) -> Vec<Option<String>> {
        group_headers(items)
            .into_iter()
            .map(|h| h.map(|h| h.to_string()))
            .collect()
    }

    fn want(headers: &[Option<&str>]) -> Vec<Option<String>> {
        headers.iter().map(|h| h.map(str::to_owned)).collect()
    }

    #[test]
    fn a_header_comes_before_the_first_item_of_each_group_and_never_before_an_ungrouped_one() {
        let items = vec![
            item("a", "a").group("Repos"),
            item("b", "b").group("Repos"),
            item("c", "c").group("Shared"),
            item("d", "d"),
        ];
        assert_eq!(
            headers(&items),
            want(&[Some("Repos"), None, Some("Shared"), None])
        );
        assert_eq!(
            headers(&[item("x", "x"), item("y", "y")]),
            want(&[None, None]),
            "items with no group draw as before"
        );
    }

    #[test]
    fn a_search_keeps_a_header_only_above_a_group_with_a_visible_item() {
        let items = vec![
            item("a", "alpha").group("Repos"),
            item("b", "beta").group("Shared"),
            item("c", "gamma").group("Repos"),
        ];
        let found = fuzzy_filter("beta", &items);
        assert_eq!(headers(&found), want(&[Some("Shared")]));
    }

    #[test]
    fn keys_move_by_item_and_the_scroll_index_counts_the_headers() {
        let items = vec![
            item("a", "a").group("Repos"),
            item("b", "b").group("Repos"),
            item("c", "c").group("Shared"),
        ];
        assert_eq!(scroll_index(&items, 0), 1);
        assert_eq!(scroll_index(&items, 1), 2);
        assert_eq!(scroll_index(&items, 2), 4);
    }

    #[test]
    fn keywords_match_without_showing() {
        let items = vec![item("a", "app").keywords(["git@github.com:me/app.git"])];
        assert_eq!(fuzzy_filter("github", &items).len(), 1);
    }

    struct Host(gpui::Entity<super::Select>, f32);

    impl gpui::Render for Host {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _, div};
            div().size_full().child(
                div()
                    .absolute()
                    .top(px(self.1))
                    .left(px(40.0))
                    .w(px(300.0))
                    .child(self.0.clone()),
            )
        }
    }

    #[gpui::test]
    fn the_popover_hangs_below_its_trigger_and_flips_above_near_the_window_bottom(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext as _;
        cx.update(ktrlr_shell::init);
        for (top, below) in [(40.0, true), (520.0, false)] {
            let window = cx.open_window(gpui::size(px(800.0), px(600.0)), |window, cx| {
                let select = cx.new(|cx| super::Select::new("pick", window, cx));
                select.update(cx, |s, cx| {
                    s.set_items(
                        (0..12)
                            .map(|i| item(&format!("v{i}"), &format!("Item {i}")))
                            .collect(),
                        cx,
                    )
                });
                Host(select, top)
            });
            let host = window.root(cx).unwrap();
            let cx = &mut gpui::VisualTestContext::from_window(window.into(), cx);
            cx.run_until_parked();
            let select = cx.read(|cx| host.read(cx).0.clone());
            cx.update(|window, app| select.update(app, |s, cx| s.open("", window, cx)));
            cx.run_until_parked();
            let trigger = cx.debug_bounds("pick").expect("the trigger laid out");
            let list = cx
                .debug_bounds("pick-popover")
                .expect("the popover laid out");
            assert_eq!(
                list.size.width, trigger.size.width,
                "as wide as its trigger"
            );
            assert_eq!(list.left(), trigger.left());
            if below {
                assert_eq!(list.top(), trigger.bottom() + px(crate::ui::popover::GAP));
            } else {
                assert_eq!(
                    list.bottom(),
                    trigger.top() - px(crate::ui::popover::GAP),
                    "no room below: above the trigger"
                );
            }
        }
    }
}
