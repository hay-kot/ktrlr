use crate::ui::tokens;
use gpui::prelude::FluentBuilder as _;
use gpui::*;

use crate::settings::{color as c, z};
use crate::ui::icons::{Icon, icon};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// The one action a form is for, in the theme's `primary` (its accent unless set).
    Primary,
    /// Everything else: an outline.
    Secondary,
    /// A primary that deletes or removes something: the theme's `danger`.
    Danger,
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A form button. `grow` makes it take the free width of its row; `kbd` shows
/// a key chip after the label. An enabled primary is the full `primary` with
/// `primary_foreground` ink; a disabled button is neutral, ignores clicks and
/// shows a not-allowed cursor.
///
/// `Button::icon` is a toolbar button that shows only an icon: a 28 px square
/// whose tooltip names it, a Tab stop of its own while enabled (Enter or Space
/// clicks it), and the same kinds as a labelled one.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    kind: ButtonKind,
    kbd: Option<SharedString>,
    disabled: bool,
    grow: bool,
    compact: bool,
    in_row: bool,
    icon: Option<Icon>,
    tip: Option<SharedString>,
    danger_ink: bool,
    selected: bool,
    tab_stop: bool,
    on_click: Option<ClickHandler>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, kind: ButtonKind) -> Self {
        Button {
            id: id.into(),
            label: label.into(),
            kind,
            kbd: None,
            disabled: false,
            grow: false,
            compact: false,
            in_row: false,
            icon: None,
            tip: None,
            danger_ink: false,
            selected: false,
            tab_stop: false,
            on_click: None,
        }
    }

    /// An icon-only toolbar button named by its tooltip.
    pub fn icon(id: impl Into<ElementId>, glyph: Icon, tip: impl Into<SharedString>, kind: ButtonKind) -> Self {
        Button { icon: Some(glyph), tip: Some(tip.into()), compact: true, ..Button::new(id, "", kind) }
    }

    /// The tooltip, shown enabled or not: a disabled button's says why it can't act.
    pub fn tip(mut self, tip: impl Into<SharedString>) -> Self {
        self.tip = Some(tip.into());
        self
    }

    /// An icon before the label.
    pub fn with_icon(mut self, glyph: Icon) -> Self {
        self.icon = Some(glyph);
        self
    }

    /// A secondary picked as one of a few: the `selected` fill in place of the outline.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// A secondary that deletes: its ink is `danger`, its outline stays quiet.
    /// Makes a labelled button a Tab stop of its own while enabled (Enter or Space clicks it), as an icon button is. For buttons that
    /// answer something drawn in the feed, such as a card, where no form's fields take Tab.
    pub fn tab_stop(mut self) -> Self {
        self.tab_stop = true;
        self
    }

    pub fn danger_ink(mut self) -> Self {
        self.danger_ink = true;
        self
    }

    pub fn kbd(mut self, keys: impl Into<SharedString>) -> Self {
        self.kbd = Some(keys.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn grow(mut self) -> Self {
        self.grow = true;
        self
    }

    /// A bar-sized button: 28 px tall, for a control that sits in a 40 px bar.
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    /// A button inside a sidebar row: as tall as the row's own buttons (`sidebar_icons::ROW_BUTTON`), for an answer the
    /// row asks for in place.
    pub fn in_row(mut self) -> Self {
        self.in_row = true;
        self
    }

    /// A primary in a dialog that deletes or removes something becomes `Danger`.
    pub(crate) fn destructive(mut self) -> Self {
        if self.kind == ButtonKind::Primary {
            self.kind = ButtonKind::Danger;
        }
        self
    }

    /// Undoes `grow`: a narrow dialog sizes its buttons to their labels.
    pub(crate) fn fit(mut self) -> Self {
        self.grow = false;
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let kind = self.kind;
        let primary = kind != ButtonKind::Secondary;
        let (fill, ink) = fill_and_ink(kind);
        let (fg, chip_fg, chip_bg) = match (primary, self.disabled) {
            (true, false) => (ink, Hsla { a: 0.72, ..ink }, Hsla { a: 0.14, ..ink }),
            (_, true) => (c("dim"), c("dim"), c("hover")),
            // A wash of the ink, not `raised`: a secondary sits on raised cards too, where a raised chip vanishes.
            (false, false) if self.danger_ink => (super::danger(), c("dim"), key_wash()),
            (false, false) => (c("foreground"), c("dim"), key_wash()),
        };
        let shade = |by: f32| Hsla { l: (fill.l + by).clamp(0.0, 1.0), ..fill };
        let selector = self.id.to_string();
        // A labelled button sits in a form whose fields take Tab; an icon button sits in a toolbar, so it is its own stop.
        let icon_only = self.icon.is_some() && self.label.is_empty();
        let focus = ((icon_only || self.tab_stop) && !self.disabled)
            .then(|| window.use_keyed_state(SharedString::from(format!("{selector}-focus")), cx, |_, cx| cx.focus_handle().tab_stop(true)).read(cx).clone());
        let (side, pad, radius, text) = if self.in_row {
            (crate::ui::sidebar_icons::ROW_BUTTON, 8.0, tokens::radius::CONTROL_SM, tokens::text::DETAIL)
        } else if self.compact {
            (28.0, 12.0, 8.0, 12.0)
        } else {
            (40.0, 16.0, 10.0, 13.0)
        };
        let side = z(side);
        div()
            .debug_selector(move || selector)
            .id(self.id)
            .flex()
            .items_center()
            .justify_center()
            .gap(z(8.0))
            .h(side)
            .when(icon_only, |d| d.w(side))
            .when(!icon_only, |d| d.px(z(pad)))
            .rounded(z(radius))
            .text_size(z(text))
            .font_weight(if primary { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
            .text_color(fg)
            .when(self.grow, |d| d.flex_1())
            .when(!self.grow, |d| d.flex_none())
            // A disabled primary drops the accent for a neutral fill, so it never
            // reads as a weaker version of the enabled one.
            .when(primary && !self.disabled, |d| d.bg(fill).hover(move |s| s.bg(shade(0.06))).active(move |s| s.bg(shade(-0.06))))
            .when(primary && self.disabled, |d| d.bg(c("raised")).border_1().border_color(c("border")))
            .when(!primary, |d| d.border_1().border_color(c("field_border")))
            .when(!primary && self.selected, |d| d.bg(c("selected")).border_color(c("selected")))
            .when(primary && focus.is_some(), |d| d.border_1().border_color(transparent_black()))
            .when_some(focus, |d, focus| d.track_focus(&focus).focus_visible(move |s| s.border_color(ring_of(kind))))
            .when(self.disabled, |d| d.cursor(CursorStyle::OperationNotAllowed))
            .when(!self.disabled, |d| {
                d.cursor_pointer()
                    .when(!primary, |d| d.hover(|s| s.bg(c("hover"))).active(|s| s.bg(c("raised"))))
                    .when_some(self.on_click, |d, handler| d.on_click(move |event, window, cx| handler(event, window, cx)))
            })
            .when_some(self.tip, |d, tip| d.tooltip(super::tip(tip)))
            .when_some(self.icon, |d, glyph| d.child(icon(glyph, 14.0, fg)))
            .when(!icon_only, |d| d.child(self.label))
            .when_some(self.kbd, |d, keys| d.child(kbd(keys, chip_fg, chip_bg)))
    }
}

/// The fill of a filled button and the text on it.
fn fill_and_ink(kind: ButtonKind) -> (Hsla, Hsla) {
    match kind {
        ButtonKind::Danger => (super::danger(), ink_on(super::danger())),
        ButtonKind::Primary | ButtonKind::Secondary => (c("primary"), c("primary_foreground")),
    }
}

/// A button's focus ring. On a filled one it is the ink: `focus` starts from the accent, as `primary` does, and would vanish on it.
fn ring_of(kind: ButtonKind) -> Hsla {
    match kind {
        ButtonKind::Secondary => c("focus"),
        ButtonKind::Primary | ButtonKind::Danger => fill_and_ink(kind).1,
    }
}

/// `#rrggbb` for an opaque colour.
pub fn hex_of(color: Hsla) -> String {
    let c = color.to_rgb();
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b))
}

/// Near-black or white, whichever contrasts more with `fill` (WCAG relative luminance).
/// The one contrast rule for text on a fill: mods reach it as `inkOn`.
pub fn ink_on(fill: Hsla) -> Hsla {
    let luminance = |color: Rgba| {
        let channel = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b)
    };
    let l = luminance(fill.to_rgb());
    let dark = hsla(0.0, 0.0, 0.07, 1.0);
    let contrast = |a: f32, b: f32| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    if contrast(l, luminance(dark.to_rgb())) >= contrast(l, 1.0) { dark } else { hsla(0.0, 0.0, 1.0, 1.0) }
}

/// The fill of a key chip on a neutral surface: a wash of `foreground`, which shows on any fill under it.
pub fn key_wash() -> Hsla {
    tokens::tint(c("foreground"), tokens::Tint::Wash)
}

/// A key chip: the shortcut a control answers to, in the colors of the
/// surface it sits on.
pub fn kbd(keys: impl Into<SharedString>, fg: Hsla, bg: Hsla) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(z(20.0))
        .px(z(6.0))
        .rounded(z(tokens::radius::CONTROL_SM))
        .bg(bg)
        .text_color(fg)
        .text_size(z(tokens::text::CAPTION))
        .font_weight(FontWeight::NORMAL)
        .child(keys.into())
}

#[cfg(test)]
mod tests {
    use super::{ButtonKind, fill_and_ink, hex_of, ink_on, ring_of};
    use crate::settings::{self, Settings};
    use gpui::{Hsla, Rgba};

    fn hex(v: u32) -> Hsla {
        Rgba { r: ((v >> 16) & 0xff) as f32 / 255.0, g: ((v >> 8) & 0xff) as f32 / 255.0, b: (v & 0xff) as f32 / 255.0, a: 1.0 }.into()
    }

    #[test]
    fn ink_is_dark_on_both_hive_ambers_and_white_on_a_dark_accent() {
        assert!(ink_on(hex(0xe5a33a)).l < 0.2, "hive");
        assert!(ink_on(hex(0xf5a524)).l < 0.2, "hive-light");
        assert!(ink_on(hex(0x1d4ed8)).l > 0.9);
    }

    #[test]
    fn a_primary_and_the_focus_ring_follow_the_settings_colours_and_never_blocked() {
        let paint = |colors: &[(&str, &str)]| {
            let colors = colors.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            settings::set(Settings { theme: "graphite".into(), colors, ..Settings::default() });
            (hex_of(fill_and_ink(ButtonKind::Primary).0), hex_of(crate::ui::form::ring(true)))
        };
        let pair = |fill: &str, ring: &str| (fill.to_owned(), ring.to_owned());
        let plain = paint(&[]);
        assert_eq!(paint(&[("blocked", "#ff00ff")]), plain);
        assert_eq!(paint(&[("accent", "#22aa55")]), pair("#22aa55", "#22aa55"));
        assert_eq!(paint(&[("primary", "#22aa55")]), pair("#22aa55", &plain.1));
        assert_eq!(paint(&[("focus", "#22aa55")]), pair(&plain.0, "#22aa55"));
        assert_eq!(hex_of(fill_and_ink(ButtonKind::Danger).0), hex_of(settings::color("danger")));
        for kind in [ButtonKind::Primary, ButtonKind::Danger] {
            assert_ne!(hex_of(ring_of(kind)), hex_of(fill_and_ink(kind).0), "{kind:?}: its ring vanishes on its fill");
        }
        assert_eq!(hex_of(ring_of(ButtonKind::Secondary)), "#22aa55");
    }

    struct Toolbar {
        clicks: Vec<&'static str>,
    }

    impl gpui::Render for Toolbar {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            let button = |id: &'static str, disabled: bool, cx: &mut gpui::Context<Self>| {
                super::Button::icon(id, crate::ui::Icon::Pencil, "Edit", super::ButtonKind::Secondary).disabled(disabled).on_click(cx.listener(move |this, _, _, cx| {
                    this.clicks.push(id);
                    cx.notify();
                }))
            };
            gpui::div().flex().child(button("one", false, cx)).child(button("off", true, cx)).child(button("two", false, cx))
        }
    }

    #[gpui::test]
    fn tab_walks_the_enabled_icon_buttons_and_enter_or_space_clicks_one(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, cx) = cx.add_window_view(|_, _| Toolbar { clicks: Vec::new() });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        crate::ui::switch::tests::press(cx, "enter");
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        crate::ui::switch::tests::press(cx, "space");
        assert_eq!(view.read_with(cx, |t, _| t.clicks.clone()), ["one", "two"], "the disabled button is no stop");
    }
}
