//! Small building blocks for first-party views, in Hive's look: icons,
//! chips, segmented controls, a search field, list rows and popover menus,
//! and for forms: a dialog, labelled fields, a select and buttons.
//! They return plain elements, so a view adds its own handlers and ids.

pub mod button;
pub mod connection_strip;
pub mod copy_button;
pub mod dialog;
pub mod file_tree;
pub mod filter;
pub mod find_bar;
pub mod form;
pub mod form_section;
pub mod guest_avatar;
pub mod icons;
pub mod layer;
pub mod list_nav;
pub mod load;
pub mod menu;
pub mod popover;
pub mod query_field;
pub mod row_window;
pub mod running_light;
pub mod select;
pub mod selection_button;
pub mod setting;
pub mod shell;
pub mod side_width;
pub mod sidebar_icons;
pub mod status_mark;
pub mod switch;
pub mod tag_input;
pub mod time;
pub mod tokens;
pub mod tree;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Input, InputEditorStyle, InputState, Textarea, TextareaState};

use crate::settings::{color as c, z};
pub use button::{Button, ButtonKind};
pub use dialog::Dialog;
pub use filter::{FilterEvent, FilterField, FilterMenu, FilterValue};
pub use icons::{Icon, icon, program_mark};
pub use load::{Load, Place, failed_note, load_note};
pub use menu::{MenuEntry, MenuKey, MenuList, RowAction, menu};
pub use popover::{Anchors, MenuAt};
pub use query_field::{QueryEvent, QueryField};
pub use running_light::running_light;
pub use select::{Select, SelectEvent, SelectItem};
pub use status_mark::status_mark;
pub use switch::Switch;
pub use tag_input::{TagInput, TagInputEvent};
pub use time::{ago, ago_long};
use tokens::{Tint, tint};

/// A tooltip: one short line over a small control.
pub struct Tip(pub SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = self.0.clone();
        div()
            .debug_selector(move || format!("tip: {text}"))
            .px(z(8.0))
            .py(z(4.0))
            .rounded(z(tokens::radius::MD))
            .border_1()
            .border_color(c("border"))
            .bg(c("popover"))
            .text_size(z(tokens::text::BODY))
            .text_color(c("foreground"))
            .child(self.0.clone())
    }
}

/// The colors a chip comes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Grey on a faint fill: counts, plain facts.
    Neutral,
    /// An outline only: a link to something else, like a parent epic.
    Outline,
    /// The theme's `accent`: an epic's progress, or any fact the person should notice first.
    Accent,
    /// Amber (`warm`): a status that needs you or is still pending.
    Warm,
    /// Green: a live session.
    Success,
    /// Red: blocked.
    Danger,
}

impl Tone {
    fn colors(self) -> (Hsla, Option<Hsla>, Option<Hsla>) {
        match self {
            Tone::Neutral => (c("chip_foreground"), Some(c("chip")), None),
            Tone::Outline => (c("muted"), None, Some(c("border"))),
            Tone::Accent => (c("accent"), Some(tint(c("accent"), Tint::Fill)), None),
            Tone::Warm => (warm(), Some(tint(warm(), Tint::Fill)), None),
            Tone::Success => (c("working"), Some(tint(c("working"), Tint::Fill)), None),
            Tone::Danger => (danger(), Some(tint(danger(), Tint::Fill)), None),
        }
    }
}

/// Red for errors and blockers: the theme's `danger`, its palette red unless it sets one.
pub fn danger() -> Hsla {
    c("danger")
}

/// The theme's warm accent (amber in Hive's themes): focus rings, primary
/// buttons, the epic tone. The theme's `accent` is its blue.
pub fn warm() -> Hsla {
    c("blocked")
}

/// A small rounded label with an optional leading icon.
pub fn chip(label: impl Into<SharedString>, icon_kind: Option<Icon>, tone: Tone) -> Div {
    let (fg, bg, border) = tone.colors();
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(z(4.0))
        .h(z(20.0))
        .px(z(8.0))
        .rounded_full()
        .max_w_full()
        .overflow_hidden()
        .text_size(z(tokens::text::DETAIL))
        .text_color(fg)
        .when_some(bg, |d, bg| d.bg(bg))
        .when_some(border, |d, b| d.border_1().border_color(b))
        .when_some(icon_kind, |d, i| d.child(icon(i, 11.0, fg)))
        .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(label.into()))
}

/// A filled count, for what waits on you (Hive's approvals pill). Nothing
/// below one: a caller that keeps the place fades the badge instead.
pub fn count_badge(count: usize) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(z(18.0))
        .min_w(z(18.0))
        .px(z(5.0))
        .rounded_full()
        .bg(c("badge"))
        .text_color(c("badge_foreground"))
        .text_size(z(tokens::text::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .child(shell::badge_text(count))
}

/// A tooltip builder for `.tooltip(..)`: one short line.
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

/// The person's monospace font, for code, paths and logs.
pub fn mono() -> SharedString {
    crate::settings::get().font_family.clone().into()
}

/// A sidebar section's header band (Hive's sidebar): the title, the section's `actions`, then its
/// count and the fold chevron at the far right. The count and the chevron have fixed slots, so the
/// last action (the +) sits at one x in every header, with or without a count; extra buttons go to its left. The band is `tokens::size::SECTION_HEADER` tall, in
/// `section_header` over a `border` line. sidebar's `heading` draws the same in a mod. Clicks,
/// right-click and drag belong to the caller.
pub fn section_header(id: impl Into<ElementId>, title: impl Into<SharedString>, actions: Vec<AnyElement>, count: Option<usize>, folded: bool) -> Stateful<Div> {
    let chevron = icon(if folded { Icon::ChevronRight } else { Icon::ChevronDown }, sidebar_icons::CHEVRON, c("dim"));
    let count = div()
        .w(z(tokens::size::SECTION_COUNT_SLOT))
        .flex_none()
        .flex()
        .justify_end()
        .debug_selector(|| "section-count-slot".to_owned())
        .when_some(count.filter(|n| *n > 0), |d, n| d.text_color(c("dim")).child(n.to_string()));
    let chevron = div().w(z(sidebar_icons::CHEVRON)).flex_none().debug_selector(|| "section-chevron-slot".to_owned()).child(chevron);
    div()
        .id(id.into())
        .h(z(tokens::size::SECTION_HEADER))
        .flex_none()
        .px(z(16.0))
        .flex()
        .items_center()
        .justify_between()
        .bg(c("section_header"))
        .border_b_1()
        .border_color(c("border"))
        .text_size(z(tokens::text::BODY))
        .text_color(c("foreground"))
        .child(div().flex_1().min_w_0().truncate().child(title.into()))
        .child(div().flex_none().flex().items_center().gap(z(2.0)).children(actions))
        .child(div().flex_none().flex().items_center().gap(z(8.0)).ml(z(8.0)).child(count).child(chevron))
}

/// A section's heading inside a view: sentence case and quiet, never caps.
pub fn section_label(text: impl Into<SharedString>) -> Div {
    div().text_size(z(tokens::text::DETAIL)).text_color(c("label")).child(text.into())
}

/// The box segments sit in.
pub fn segmented() -> Div {
    div().flex().flex_none().items_center().gap(z(2.0)).p(z(2.0)).rounded(z(tokens::radius::LG)).border_1().border_color(c("border"))
}

/// One segment: a label and an optional count beside it.
pub fn segment(id: impl Into<ElementId>, label: impl Into<SharedString>, count: Option<usize>, selected: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .gap(z(6.0))
        .h(z(24.0))
        .px(z(9.0))
        .rounded(z(tokens::radius::MD))
        .cursor_pointer()
        .text_size(z(tokens::text::BODY))
        .when(selected, |d| d.bg(c("raised")).text_color(c("foreground")))
        .when(!selected, |d| d.text_color(c("muted")).hover(|s| s.bg(c("hover")).text_color(c("foreground"))))
        .child(label.into())
        .when_some(count, |d, n| d.child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(n.to_string())))
}

/// A segment with a leading icon, for toggles in a dialog header. A disabled
/// one fades and takes no clicks, so it stays visible for what comes later.
pub fn icon_segment(id: impl Into<ElementId>, kind: Icon, label: impl Into<SharedString>, selected: bool, disabled: bool) -> Stateful<Div> {
    let tone = if selected { c("foreground") } else { c("muted") };
    div()
        .id(id.into())
        .flex()
        .items_center()
        .gap(z(7.0))
        .h(z(26.0))
        .px(z(11.0))
        .rounded(z(tokens::radius::CONTROL))
        .text_size(z(tokens::text::BODY))
        .text_color(tone)
        .when(selected, |d| d.bg(c("raised")))
        .when(disabled, |d| d.opacity(tokens::fade::DISABLED))
        .when(!disabled && !selected, |d| d.cursor_pointer().hover(|s| s.bg(c("hover")).text_color(c("foreground"))))
        .child(icon(kind, 13.0, tone))
        .child(label.into())
}

/// A square button with one icon, as the toolbars use.
pub fn icon_button(id: impl Into<ElementId>, kind: Icon, selected: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(z(24.0))
        .rounded(z(tokens::radius::MD))
        .cursor_pointer()
        .when(selected, |d| d.bg(c("raised")))
        .when(!selected, |d| d.hover(|s| s.bg(c("hover"))))
        .child(icon(kind, 14.0, if selected { c("foreground") } else { c("muted") }))
}

/// A bordered control that holds a label and an icon: Filter, a status picker.
pub fn control(id: impl Into<ElementId>, open: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .gap(z(6.0))
        .h(z(28.0))
        .px(z(9.0))
        .rounded(z(tokens::radius::CONTROL))
        .border_1()
        .border_color(if open { c("accent") } else { c("border") })
        .cursor_pointer()
        .text_size(z(tokens::text::BODY))
        .text_color(c("foreground"))
        .hover(|s| s.bg(c("hover")))
}

/// A Code or Tasks tab's view switcher: the view it shows (or `all`), a dot when the tab's
/// query differs from the view's, and a chevron. The tab's views and Save sit in its menu.
pub fn view_switch(id: impl Into<ElementId>, label: SharedString, edited: bool) -> Stateful<Div> {
    control(id, false).max_w(z(220.0)).child(div().min_w_0().truncate().child(label)).when(edited, |d| d.child(div().flex_none().size(z(6.0)).rounded_full().bg(c("accent")))).child(icon(
        Icon::ChevronDown,
        12.0,
        c("dim"),
    ))
}

/// The colors a text field takes from the theme.
pub fn input_style() -> InputEditorStyle {
    InputEditorStyle {
        foreground: c("foreground"),
        muted_foreground: c("dim"),
        background: Hsla::transparent_black(),
        border: Hsla::transparent_black(),
        selection: c("selection"),
        caret: c("foreground"),
        ..InputEditorStyle::default()
    }
}

/// How far a one-line field's text sits in from its box's border, so every field's text starts at the same place.
pub const FIELD_INSET: f32 = 9.0;

/// A one-line field in a bordered box, with an optional leading icon.
pub fn field(state: &Entity<InputState>, leading: Option<Icon>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(z(6.0))
        .h(z(28.0))
        .px(z(FIELD_INSET))
        .rounded(z(tokens::radius::CONTROL))
        .border_1()
        .border_color(c("border"))
        .bg(c("canvas"))
        .when_some(leading, |d, i| d.child(icon(i, 13.0, c("dim"))))
        .child(div().flex_1().min_w_0().text_size(z(tokens::text::BODY)).child(Input::new(state)))
}

/// A multi-line field in a bordered box, with a hint under the text (how to
/// send it, say). Its height follows the state's rows or auto-grow.
pub fn text_area(state: &Entity<TextareaState>, hint: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(z(4.0))
        .px(z(10.0))
        .py(z(8.0))
        .rounded(z(tokens::radius::CONTROL))
        .border_1()
        .border_color(c("border"))
        .bg(c("canvas"))
        .child(div().text_size(z(tokens::text::FIELD)).child(Textarea::new(state)))
        .child(div().flex().justify_end().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(hint))
}

/// A text area's hint line that shows the keys as the dialogs' key chips, then the word: `⌘ ↵ post`.
pub fn key_hint(keys: &[&str], then: impl Into<SharedString>) -> Div {
    div().flex().items_center().gap(z(6.0)).children(keys.iter().map(|k| button::kbd(k.to_string(), c("chip_foreground"), c("chip")))).child(then.into())
}

/// What a pane shows when it has nothing to show: a title and an optional body, centred. The bundled
/// `placeholder` mod (Inbox) draws the same, so every empty pane reads alike.
pub fn empty_state(title: impl Into<SharedString>, body: Option<SharedString>) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(z(8.0))
        .p(z(24.0))
        .child(div().text_size(z(tokens::text::TITLE)).font_weight(FontWeight::MEDIUM).text_color(c("foreground")).child(title.into()))
        .when_some(body, |d, body| d.child(div().max_w(z(320.0)).text_size(z(tokens::text::BODY)).text_center().text_color(c("muted")).child(body)))
}

/// An empty sidebar list's one line, in the place and box of its first row: the session tree's sections, the
/// sidebar mod's (`emptyHint` in `rows.js`), Drive's tree and the Runs list.
pub fn empty_hint(text: impl Into<SharedString>) -> Div {
    div()
        .mt(z(tree::SESSIONS.gap_above()))
        .py(z(6.0))
        .pl(z(tree::SESSIONS.indent(0)))
        .pr(z(tree::SESSIONS.right()))
        .text_size(z(tokens::text::BODY))
        .line_height(z(18.0))
        .text_color(c("dim"))
        .whitespace_normal()
        .child(text.into())
}

/// The search box: a field with a magnifier.
pub fn search_field(state: &Entity<InputState>) -> Div {
    field(state, Some(Icon::Search))
}

/// A flat list's row (Tasks, Runs, the Inbox list): full width, `height` tall (`tokens::size::LIST_ROW`
/// or `LIST_ROW_TALL`), a divider under it, the hover fill, and the trees' quiet selection (Hayden:
/// one selection look for every list). Children marked `hover_only` with `group` show while the
/// row is hovered.
pub fn list_row(id: impl Into<ElementId>, group: &'static str, height: f32, selected: bool) -> Stateful<Div> {
    let row = div().id(id.into()).group(group).flex().flex_none().items_center().gap(z(10.0)).h(z(height)).px(z(14.0)).border_b_1().border_color(c("border")).cursor_pointer();
    if selected { quiet_selection(row) } else { row.hover(|s| s.bg(c("hover"))) }
}

/// A label being renamed, edited where it stands (Hive's inline rename): the
/// same font and spot, the text selected, a cursor, no box. The field is as
/// wide as its text (drawn once invisibly to take the space) and stops where
/// the row runs out, so nothing next to the label moves. The owner notifies
/// on the input's Change so the width follows the typing. The mods'
/// `Rename` in `defaults/ktrlr-ui/ktrlr-ui.js` draws the same field.
pub fn inline_edit(input: &Entity<InputState>, cx: &App) -> Div {
    let text = input.read(cx).value().to_string();
    div()
        .relative()
        .min_w_0()
        // Room for the cursor after the last letter, and for an empty name.
        .child(div().debug_selector(|| "inline-edit-text".into()).invisible().whitespace_nowrap().overflow_hidden().pr(px(2.0)).child(if text.is_empty() { " ".to_owned() } else { text }))
        // The field scrolls once its text plus a 10 px right margin
        // (gpui-kit's RIGHT_MARGIN) passes its width, which hid the first
        // letter ("hive-1" as "ive-1"). It reaches past the text into the
        // row's gap instead, so the row doesn't move.
        .child(div().debug_selector(|| "inline-edit-field".into()).absolute().top_0().bottom_0().left_0().right(px(-14.0)).child(gpui_base::input::Input::new(input)))
}

/// A list row in hand during a drag: the row itself, lifted, with a `drag`
/// border. Every list drag looks like this; the Terminals section draws its
/// held row the same way (`defaults/mods/sidebar/terminals.js`).
pub fn lifted_row<E: Styled>(row: E) -> E {
    row.opacity(tokens::fade::HELD).border_1().border_color(c(crate::settings::DRAG)).bg(c("chrome"))
}

/// A row's trailing status, which gives its place to the row's hover X: only
/// one of them shows at a time.
pub fn hidden_on_hover<E: InteractiveElement + Styled>(status: E, group: &'static str) -> E {
    status.group_hover(group, |s| s.opacity(0.0))
}

/// The selected row of a tree (Hayden: Hive's look): a bar on its left edge
/// and at most a faint tint, so the tree's guide lines stay visible under it.
pub fn quiet_selection(row: Stateful<Div>) -> Stateful<Div> {
    left_bar(row, c("focus"), c("row_step")).text_color(c("focus"))
}

/// The quiet selection for a row whose content has colours of its own, such as an inbox card with a question: the bar and the
/// tint, and the text keeps its colours (Hayden, t-52v99iuv).
pub fn quiet_selection_edge(row: Stateful<Div>) -> Stateful<Div> {
    left_bar(row, c("focus"), c("row_step"))
}

/// The keyboard's place in a tree or list, shown only when the keyboard put
/// it there (focus-visible): selection's shape, fainter, never a box that
/// cuts through the guide lines.
pub fn keyboard_focus(row: Stateful<Div>) -> Stateful<Div> {
    left_bar(row, c("focus").opacity(0.55), c("hover"))
}

fn left_bar(row: Stateful<Div>, bar: Hsla, tint: Hsla) -> Stateful<Div> {
    row.relative().bg(tint).child(div().absolute().left_0().top_0().bottom_0().w(px(2.0)).bg(bar))
}

/// Shows an element only while its row (`group`) is hovered. It keeps its
/// space either way, so the row does not shift.
pub fn hover_only<E: InteractiveElement + Styled>(element: E, group: &'static str) -> E {
    element.opacity(0.0).group_hover(group, |s| s.opacity(1.0))
}

#[cfg(test)]
mod section_header_tests {
    use super::section_header;
    use gpui::{IntoElement, Render, TestAppContext, Window, div, prelude::*};

    struct Headers;

    impl Render for Headers {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let plus = |id: &'static str| div().id(id).debug_selector(move || id.to_owned()).w(gpui::px(22.0)).h(gpui::px(22.0)).into_any_element();
            let extra = |id: &'static str| div().id(id).debug_selector(move || id.to_owned()).w(gpui::px(22.0)).h(gpui::px(22.0)).into_any_element();
            div()
                .w(gpui::px(300.0))
                .flex()
                .flex_col()
                .child(section_header("h-none", "Terminals", vec![plus("plus-none")], None, false))
                .child(section_header("h-three", "Sessions", vec![extra("extra-three"), plus("plus-three")], Some(3), false))
                .child(section_header("h-many", "Chats", vec![extra("extra-many"), plus("plus-many")], Some(42), true))
        }
    }

    #[gpui::test]
    fn the_plus_sits_at_one_x_in_every_header_and_extra_buttons_stay_left_of_it(cx: &mut TestAppContext) {
        let (_headers, cx) = cx.add_window_view(|_, _| Headers);
        cx.run_until_parked();
        let mut right = |id: &'static str| cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} drawn")).right();
        assert_eq!(right("plus-none"), right("plus-three"));
        assert_eq!(right("plus-three"), right("plus-many"));
        let plus_left = cx.debug_bounds("plus-three").unwrap().left();
        assert!(cx.debug_bounds("extra-three").unwrap().right() <= plus_left);
    }
}

#[cfg(test)]
mod chip_tests {
    use super::{Tone, c, chip, warm};
    use gpui::{AbsoluteLength, Styled};

    #[test]
    fn a_chip_is_a_pill() {
        let radius = chip("x", None, Tone::Neutral).style().corner_radii.top_left;
        assert!(matches!(radius, Some(AbsoluteLength::Pixels(p)) if f32::from(p) >= 1000.0), "{radius:?}");
    }

    #[test]
    fn accent_draws_the_themes_accent_and_warm_draws_the_amber_status_colour() {
        assert_eq!(Tone::Accent.colors().0, c("accent"));
        assert_eq!(Tone::Warm.colors().0, warm());
        assert_ne!(Tone::Accent.colors().0, Tone::Warm.colors().0);
    }
}
