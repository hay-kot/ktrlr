//! A search field that holds a whole filter as text (`repo:a,b status:open
//! words`), with the Filter dropdown as a builder for it (hc-it3m52yc): the
//! text is the only place filters show. The dropdown writes and removes
//! tokens, keys complete as they are typed, known keys show dim and unknown
//! ones get a wavy underline, and an X clears the text.
//!
//! A `Grammar` says which keys a list reads; the tasks view and the Code
//! tabs' sidebar each have one.

use crate::ui::tokens;
use std::collections::HashMap;
use std::ops::Range;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextDecoration};

use super::{FilterEvent, FilterField, FilterMenu, Icon, MenuAt, sidebar_icons};
use crate::settings::{self, color as c, z};

/// The keys a query reads and how its Filter dropdown edits it.
pub struct Grammar {
    /// The keys as typed, colon included: `status:`.
    pub keys: &'static [&'static str],
    /// Keys whose value is a list (`a,b`; tags also `a+b`): completion works
    /// on the part after the last separator.
    pub lists: &'static [&'static str],
    /// The text with `value` of the dropdown's field `key` checked or unchecked.
    pub toggle: fn(&str, &str, &str) -> String,
    /// How many filters the text applies: the Filter button's count.
    pub count: fn(&str) -> usize,
}

/// How the field colors a piece of the query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// `-status:` of a key the grammar reads.
    Key,
    /// Its values.
    Value,
    /// A token shaped like a qualifier whose key the grammar does not read.
    Unknown,
}

/// `-key:value` split into its parts, or None for a plain word.
pub fn shape(token: &str) -> Option<(bool, String, &str)> {
    let (negated, rest) = token
        .strip_prefix('-')
        .map_or((false, token), |r| (true, r));
    let (key, value) = rest.split_once(':')?;
    (!key.is_empty() && key.chars().all(|c| c.is_ascii_alphabetic()) && !value.is_empty())
        .then(|| (negated, key.to_ascii_lowercase(), value))
}

fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split(char::is_whitespace)
        .scan(0, |at, word| {
            let start = *at;
            *at += word.len() + 1;
            Some((start, word))
        })
        .filter(|(_, w)| !w.is_empty())
}

impl Grammar {
    fn reads(&self, key: &str) -> bool {
        self.keys.iter().any(|k| k.strip_suffix(':') == Some(key))
    }

    /// The byte ranges of the query's qualifiers, split into key and value,
    /// and of tokens whose key it does not read. A known key with a value it
    /// cannot read yet (`status:in` while typing) still counts.
    pub fn parts(&self, text: &str) -> Vec<(Range<usize>, Part)> {
        let mut out = Vec::new();
        for (start, word) in words(text) {
            match shape(word) {
                Some((_, key, _)) if self.reads(&key) => {
                    let colon = start + word.find(':').unwrap_or(0) + 1;
                    out.push((start..colon, Part::Key));
                    out.push((colon..start + word.len(), Part::Value));
                }
                Some(_) => out.push((start..start + word.len(), Part::Unknown)),
                None => {}
            }
        }
        out
    }

    /// Completions for the word that ends at `cursor`: a key while there is
    /// no colon, else values of that key from `values`. Nothing for a value
    /// typed out in full.
    pub fn complete(
        &self,
        text: &str,
        cursor: usize,
        values: impl Fn(&str) -> Vec<String>,
    ) -> Option<Completion> {
        let before = text.get(..cursor)?;
        let start = before.rfind(char::is_whitespace).map_or(0, |i| i + 1);
        let word = &before[start..];
        let bare = word.strip_prefix('-').unwrap_or(word);
        let lead = word.len() - bare.len();
        let Some((key, typed)) = bare.split_once(':') else {
            let items: Vec<String> = self
                .keys
                .iter()
                .filter(|k| !bare.is_empty() && k.starts_with(&bare.to_ascii_lowercase()))
                .map(|k| (*k).to_owned())
                .collect();
            return (!items.is_empty()).then(|| Completion {
                range: start + lead..cursor,
                items,
            });
        };
        let key = key.to_ascii_lowercase();
        let from = if self.lists.contains(&key.as_str()) {
            typed.rfind([',', '+']).map_or(0, |i| i + 1)
        } else {
            0
        };
        let part = typed[from..].to_lowercase();
        let all = values(&key);
        if all.iter().any(|v| v.to_lowercase() == part) {
            return None;
        }
        let (mut prefix, contains): (Vec<String>, Vec<String>) = all
            .into_iter()
            .filter(|v| v.to_lowercase().contains(&part))
            .partition(|v| v.to_lowercase().starts_with(&part));
        prefix.extend(contains);
        prefix.truncate(8);
        let at = start + lead + key.len() + 1 + from;
        (!prefix.is_empty()).then(|| Completion {
            range: at..cursor,
            items: prefix,
        })
    }
}

/// What completes the word at the cursor: the byte range it replaces and
/// what goes there, best first.
#[derive(Clone, Debug, PartialEq)]
pub struct Completion {
    pub range: Range<usize>,
    pub items: Vec<String>,
}

/// The values each key completes: the dropdown's own lists, so typing and
/// the dropdown offer the same things.
pub fn completes(fields: &[FilterField]) -> HashMap<String, Vec<String>> {
    fields
        .iter()
        .map(|f| {
            (
                f.key.to_string(),
                f.values.iter().map(|v| v.value.to_string()).collect(),
            )
        })
        .collect()
}

pub enum QueryEvent {
    /// The text changed, by typing, a completion, the dropdown or the X.
    Change(String),
    /// The dropdown closed while it had the keyboard: the owner says where it goes.
    MenuClosed,
    /// Esc in the field with no dropdown or completions open: the owner decides what it ends.
    Escape,
}

pub struct QueryField {
    id: SharedString,
    grammar: &'static Grammar,
    input: Entity<InputState>,
    menu: Entity<FilterMenu>,
    /// The values the field completes, by key.
    completes: HashMap<String, Vec<String>>,
    /// The completion row the keyboard is on.
    completion_at: usize,
    /// Esc closed the completions for this text; they come back once it changes.
    completion_closed: Option<String>,
    /// The text whose tokens the field colors now.
    decorated: Option<String>,
    /// Drawn as a sidebar row, not a bordered box: set with `sidebar`.
    sidebar: bool,
    /// The grammar, too long for a placeholder that must fit the narrowest field: shown on hover.
    hint: Option<SharedString>,
    anchors: super::Anchors,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<QueryEvent> for QueryField {}

impl QueryField {
    pub fn new(
        id: &str,
        placeholder: &str,
        grammar: &'static Grammar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.to_owned()));
        let changes = cx.subscribe(&input, |this: &mut Self, input, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                let text = input.read(cx).value().to_string();
                this.decorate(&text, cx);
                cx.emit(QueryEvent::Change(text));
                cx.notify();
            }
        });
        let menu = cx.new(|cx| FilterMenu::new(format!("{id}-filter-menu"), window, cx));
        let menu_events = cx.subscribe_in(
            &menu,
            window,
            |this, menu, event: &FilterEvent, window, cx| match event {
                FilterEvent::Toggle { field, value } => {
                    let next = (this.grammar.toggle)(&this.text(cx), field, value);
                    this.input.update(cx, |s, cx| s.set_value(next, window, cx));
                    cx.notify();
                }
                FilterEvent::Close => {
                    if menu.read(cx).has_focus(window, cx) {
                        cx.emit(QueryEvent::MenuClosed);
                    }
                }
            },
        );
        let weak = cx.entity().downgrade();
        // The inputs bind the arrows, Enter and Esc as actions that run first.
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let handled = weak
                .update(cx, |this, cx| {
                    let handled = this
                        .menu
                        .update(cx, |menu, cx| menu.handle_key(&event.keystroke, window, cx))
                        || this.completion_key(&event.keystroke, window, cx);
                    let plain_escape = event.keystroke.key == "escape"
                        && !event.keystroke.modifiers.modified()
                        && this.input.read(cx).focus_handle(cx).is_focused(window);
                    if !handled && plain_escape {
                        cx.emit(QueryEvent::Escape);
                    }
                    handled
                })
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
        QueryField {
            id: id.to_owned().into(),
            grammar,
            input,
            menu,
            completes: HashMap::new(),
            completion_at: 0,
            completion_closed: None,
            decorated: None,
            sidebar: false,
            hint: None,
            anchors: super::Anchors::default(),
            _subscriptions: [changes, menu_events, keys],
        }
    }

    /// Draws the field as a sidebar row (Hayden, t-jbo4yxiu): no box, the search
    /// icon and the Filter button on the sidebar icon spec, and `hint` (the
    /// grammar, too long for the short placeholder) in a tooltip.
    pub fn sidebar(self, hint: &str) -> Self {
        Self {
            sidebar: true,
            ..self.hint(hint)
        }
    }

    /// The grammar on hover, so the placeholder can stay a few words that a
    /// narrow pane does not cut off.
    pub fn hint(mut self, hint: &str) -> Self {
        self.hint = Some(hint.to_owned().into());
        self
    }

    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Replaces the text, caret at its end. `focus` gives the field the keyboard.
    /// A text that differs only in its surrounding spaces keeps the field as
    /// typed: owners save the query trimmed and write it back on each change,
    /// which would eat the space before the next term (t-zcl4zef3).
    pub fn set_text(
        &mut self,
        text: String,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.text(cx).trim() != text.trim() {
            let end = text.len();
            self.input.update(cx, |s, cx| {
                s.set_value(text, window, cx);
                s.set_selected_range(end..end, cx);
            });
        }
        if focus {
            self.focus(window, cx);
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.input.read(cx).focus_handle(cx), cx);
    }

    /// The field or its open dropdown has the keyboard.
    pub fn typing(&self, window: &Window, cx: &App) -> bool {
        self.menu.read(cx).is_open() || self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    /// What the dropdown lists and the field completes: `extra` adds values
    /// for keys the dropdown does not show.
    pub fn set_fields(
        &mut self,
        fields: Vec<FilterField>,
        extra: HashMap<String, Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        let mut all = completes(&fields);
        all.extend(extra);
        self.completes = all;
        self.menu.update(cx, |menu, cx| menu.set_fields(fields, cx));
    }

    /// Opens the dropdown under its button, at `field` when given, or closes it.
    pub fn open_filter(
        &mut self,
        open: bool,
        field: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !open {
            self.menu.update(cx, |menu, cx| menu.close(window, cx));
            return;
        }
        let at = self.anchors.below("filter", point(px(0.0), px(0.0)));
        self.menu
            .update(cx, |menu, cx| menu.open(at, field, window, cx));
    }

    /// The Filter button: opens the dropdown below it, or closes it.
    pub fn toggle_filter(
        &mut self,
        pointer: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self.anchors.below("filter", pointer);
        self.menu.update(cx, |menu, cx| {
            if menu.is_open() {
                menu.close(window, cx)
            } else {
                menu.open(at, None, window, cx)
            }
        });
    }

    fn completion(&self, cx: &App) -> Option<Completion> {
        let input = self.input.read(cx);
        let text = input.value().to_string();
        if self.completion_closed.as_deref() == Some(text.as_str()) {
            return None;
        }
        self.grammar.complete(&text, input.cursor(), |key| {
            self.completes.get(key).cloned().unwrap_or_default()
        })
    }

    /// Arrows, Tab, Enter and Esc for the completions while the field types.
    fn completion_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.input.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let Some(completion) = self.completion(cx) else {
            return false;
        };
        let m = keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return false;
        }
        let last = completion.items.len() - 1;
        match keystroke.key.as_str() {
            "down" => self.completion_at = (self.completion_at + 1).min(last),
            "up" => self.completion_at = self.completion_at.saturating_sub(1),
            "tab" | "enter" => self.accept(&completion, self.completion_at.min(last), window, cx),
            "escape" => self.completion_closed = Some(self.text(cx)),
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Puts the item in place of the typed word. A value at the end of the
    /// text gets a space after it, so the next token can start.
    fn accept(
        &mut self,
        completion: &Completion,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = completion.items.get(at) else {
            return;
        };
        let text = self.text(cx);
        let range = completion.range.clone();
        let mut next = format!("{}{item}{}", &text[..range.start], &text[range.end..]);
        let mut caret = range.start + item.len();
        if !item.ends_with(':') && caret == next.len() {
            next.push(' ');
            caret += 1;
        }
        self.completion_at = 0;
        self.input.update(cx, |s, cx| {
            s.set_value(next, window, cx);
            s.set_selected_range(caret..caret, cx);
        });
        self.focus(window, cx);
    }

    fn decorate(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.decorated.as_deref() == Some(text) {
            return;
        }
        let decorations = self
            .grammar
            .parts(text)
            .into_iter()
            .filter_map(|(range, part)| {
                let style = match part {
                    Part::Key => HighlightStyle {
                        color: Some(c("dim")),
                        ..Default::default()
                    },
                    Part::Value => return None,
                    Part::Unknown => HighlightStyle {
                        underline: Some(UnderlineStyle {
                            thickness: px(1.0),
                            color: Some(super::danger()),
                            wavy: true,
                        }),
                        ..Default::default()
                    },
                };
                Some(TextDecoration::new(range, style))
            })
            .collect();
        self.input
            .update(cx, |s, cx| s.set_decorations(decorations, cx));
        self.decorated = Some(text.to_owned());
    }

    /// The completions under the field, while it has the keyboard.
    fn render_completion(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.input.read(cx).focus_handle(cx).is_focused(window) {
            return None;
        }
        let completion = self.completion(cx)?;
        let field = self.anchors.bounds("search")?;
        let at = self.completion_at.min(completion.items.len() - 1);
        let rows = completion.items.iter().enumerate().map(|(n, item)| {
            let shown = completion.clone();
            super::select::row(
                SharedString::from(format!("{}-complete-{n}", self.id)),
                n == at,
                true,
            )
            .cursor_pointer()
            .font_family(SharedString::from(settings::get().font_family.clone()))
            .text_size(z(tokens::text::BODY))
            .child(item.clone())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.accept(&shown, n, window, cx);
                }),
            )
        });
        let list =
            super::select::popover_chrome(SharedString::from(format!("{}-completion", self.id)))
                .min_w(z(220.0))
                .max_w(field.size.width.max(z(220.0)))
                .p(z(4.0))
                .children(rows);
        Some(
            deferred(super::popover::place(MenuAt::Below(field)).child(list))
                .with_priority(40)
                .into_any_element(),
        )
    }

    /// The X in the field: clears the whole text. Faded, not gone, when there is nothing to clear.
    fn clear_button(&self, empty: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let id = SharedString::from(format!("{}-clear", self.id));
        let el = if self.sidebar {
            sidebar_clear(id, empty)
        } else {
            div()
                .id(id)
                .flex_none()
                .rounded(z(tokens::radius::SM))
                .hover(|s| s.bg(c("hover")))
                .child(super::icon(Icon::Close, 12.0, c("dim")))
                .when(empty, |d| d.opacity(tokens::fade::DISABLED))
                .when(!empty, |d| d.cursor_pointer())
        };
        el.when(!empty, |d| {
            d.on_click(cx.listener(|this, _, window, cx| {
                this.input.update(cx, |s, cx| s.set_value("", window, cx));
                this.focus(window, cx);
                cx.notify();
            }))
        })
    }
}

impl Render for QueryField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.input
            .update(cx, |s, _| s.set_editor_style(super::input_style()));
        let text = self.text(cx);
        self.decorate(&text, cx);
        let count = (self.grammar.count)(&text);
        let open = self.menu.read(cx).is_open();
        let badge = (count > 0).then(|| {
            div()
                .px(z(5.0))
                .rounded(z(tokens::radius::SM))
                .bg(c("accent"))
                .text_color(c("accent_foreground"))
                .text_size(z(tokens::text::CAPTION))
                .font_family(SharedString::from(settings::get().font_family.clone()))
                .child(count.to_string())
        });
        let button = super::control(SharedString::from(format!("{}-filter", self.id)), open)
            .relative()
            .child(self.anchors.track("filter"))
            .child(super::icon(Icon::Filter, 13.0, c("muted")))
            .child("Filter")
            .children(badge)
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                this.toggle_filter(event.position(), window, cx)
            }));
        let completion = self.render_completion(window, cx);
        let hint = self.hint.clone().unwrap_or_default();
        if self.sidebar {
            return self
                .render_sidebar(hint, count, open, &text, completion, cx)
                .into_any_element();
        }
        div()
            .flex()
            .items_center()
            .gap(z(8.0))
            .w_full()
            .child(
                super::search_field(&self.input)
                    .id(SharedString::from(format!("{}-field", self.id)))
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(self.anchors.track("search"))
                    .child(self.clear_button(text.is_empty(), cx))
                    .when(!hint.is_empty(), |d| {
                        d.tooltip(move |_, cx| cx.new(|_| super::Tip(hint.clone())).into())
                    }),
            )
            .child(button)
            .children(completion)
            .child(self.menu.clone())
            .into_any_element()
    }
}

impl QueryField {
    /// The sidebar row: search icon, the text, its clear X, and Filter as a
    /// header icon. A filter that is on turns Filter's icon to the accent with
    /// a dot, the one state a sidebar header icon shows.
    fn render_sidebar(
        &self,
        hint: SharedString,
        count: usize,
        open: bool,
        text: &str,
        completion: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let on = count > 0;
        let tip = if on {
            format!("Filter ({count} on)")
        } else {
            "Filter".to_owned()
        };
        let button = sidebar_icons::header_frame(SharedString::from(format!("{}-filter", self.id)))
            .when(open, |d| d.bg(c("hover")))
            .child(self.anchors.track("filter"))
            .child(if on {
                super::icon(Icon::Filter, sidebar_icons::HEADER_ICON, c("accent"))
            } else {
                sidebar_icons::button_icon(Icon::Filter, sidebar_icons::HEADER_ICON)
            })
            .when(on, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(z(3.0))
                        .right(z(3.0))
                        .size(z(5.0))
                        .rounded_full()
                        .bg(c("accent")),
                )
            })
            .tooltip(move |_, cx| cx.new(|_| super::Tip(tip.clone().into())).into())
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                this.toggle_filter(event.position(), window, cx)
            }));
        let field = sidebar_search(
            SharedString::from(format!("{}-field", self.id)),
            &self.input,
            self.clear_button(text.is_empty(), cx),
        )
        .child(self.anchors.track("search"))
        .tooltip(move |_, cx| cx.new(|_| super::Tip(hint.clone())).into());
        div()
            .flex()
            .items_center()
            .gap(z(2.0))
            .w_full()
            .child(field)
            .child(button)
            .children(completion)
            .child(self.menu.clone())
    }
}

/// The sidebar filter's field (Hayden, t-jbo4yxiu): no box, the search icon, the text, then `clear`, on the sidebar
/// icon spec. The Code tabs' scope bar draws it through `QueryField::sidebar`; a plain search such as Drive's uses it
/// directly, so both read as one field (t-vs8xubmq).
pub fn sidebar_search(
    id: SharedString,
    input: &Entity<InputState>,
    clear: impl IntoElement,
) -> Stateful<Div> {
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(move || selector.clone())
        .relative()
        .flex_1()
        .min_w_0()
        .h(z(sidebar_icons::HEADER_BUTTON))
        .flex()
        .items_center()
        .gap(z(6.0))
        .child(super::icon(
            Icon::Search,
            sidebar_icons::HEADER_ICON,
            c("dim"),
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(z(tokens::text::BODY))
                .child(gpui_base::input::Input::new(input)),
        )
        .child(clear)
}

/// The sidebar field's X: faded, not gone, when there is nothing to clear. The click is the caller's.
pub fn sidebar_clear(id: SharedString, empty: bool) -> Stateful<Div> {
    sidebar_icons::row_button(id, Icon::Close)
        .when(empty, |d| d.opacity(tokens::fade::DISABLED))
        .when(!empty, |d| d.cursor_pointer())
}
