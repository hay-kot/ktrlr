use crate::ui::tokens;
use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::warm;
use crate::settings::{color as c, z};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// The one action a form is for, in the theme's warm accent.
    Primary,
    /// Everything else: an outline.
    Secondary,
    /// A primary that deletes or removes something: the theme's `danger`.
    Danger,
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A form button. `grow` makes it take the free width of its row; `kbd` shows
/// a key chip after the label. An enabled primary is the full warm accent with
/// ink picked for contrast; a disabled button is neutral, ignores clicks and
/// shows a not-allowed cursor.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    kind: ButtonKind,
    kbd: Option<SharedString>,
    disabled: bool,
    grow: bool,
    compact: bool,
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
            on_click: None,
        }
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

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let primary = self.kind != ButtonKind::Secondary;
        let fill = if self.kind == ButtonKind::Danger {
            super::danger()
        } else {
            warm()
        };
        let ink = ink_on(fill);
        let (fg, chip_fg, chip_bg) = match (primary, self.disabled) {
            (true, false) => (ink, Hsla { a: 0.72, ..ink }, Hsla { a: 0.14, ..ink }),
            (_, true) => (c("dim"), c("dim"), c("hover")),
            (false, false) => (c("foreground"), c("dim"), c("raised")),
        };
        let shade = |by: f32| Hsla {
            l: (fill.l + by).clamp(0.0, 1.0),
            ..fill
        };
        let selector = self.id.to_string();
        div()
            .debug_selector(move || selector)
            .id(self.id)
            .flex()
            .items_center()
            .justify_center()
            .gap(z(8.0))
            .h(z(if self.compact { 28.0 } else { 40.0 }))
            .px(z(if self.compact { 12.0 } else { 16.0 }))
            .rounded(z(if self.compact { 8.0 } else { 10.0 }))
            .text_size(z(if self.compact { 12.0 } else { 13.0 }))
            .font_weight(if primary {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(fg)
            .when(self.grow, |d| d.flex_1())
            .when(!self.grow, |d| d.flex_none())
            // A disabled primary drops the accent for a neutral fill, so it never
            // reads as a weaker version of the enabled one.
            .when(primary && !self.disabled, |d| {
                d.bg(fill)
                    .hover(move |s| s.bg(shade(0.06)))
                    .active(move |s| s.bg(shade(-0.06)))
            })
            .when(primary && self.disabled, |d| {
                d.bg(c("raised")).border_1().border_color(c("border"))
            })
            .when(!primary, |d| d.border_1().border_color(c("ring")))
            .when(self.disabled, |d| {
                d.cursor(CursorStyle::OperationNotAllowed)
            })
            .when(!self.disabled, |d| {
                d.cursor_pointer()
                    .when(!primary, |d| {
                        d.hover(|s| s.bg(c("hover"))).active(|s| s.bg(c("raised")))
                    })
                    .when_some(self.on_click, |d, handler| {
                        d.on_click(move |event, window, cx| handler(event, window, cx))
                    })
            })
            .child(self.label)
            .when_some(self.kbd, |d, keys| d.child(kbd(keys, chip_fg, chip_bg)))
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
        let channel = |v: f32| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b)
    };
    let l = luminance(fill.to_rgb());
    let dark = hsla(0.0, 0.0, 0.07, 1.0);
    let contrast = |a: f32, b: f32| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    if contrast(l, luminance(dark.to_rgb())) >= contrast(l, 1.0) {
        dark
    } else {
        hsla(0.0, 0.0, 1.0, 1.0)
    }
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
    use super::ink_on;
    use gpui::{Hsla, Rgba};

    fn hex(v: u32) -> Hsla {
        Rgba {
            r: ((v >> 16) & 0xff) as f32 / 255.0,
            g: ((v >> 8) & 0xff) as f32 / 255.0,
            b: (v & 0xff) as f32 / 255.0,
            a: 1.0,
        }
        .into()
    }

    #[test]
    fn ink_is_dark_on_both_hive_ambers_and_white_on_a_dark_accent() {
        assert!(ink_on(hex(0xe5a33a)).l < 0.2, "hive");
        assert!(ink_on(hex(0xf5a524)).l < 0.2, "hive-light");
        assert!(ink_on(hex(0x1d4ed8)).l > 0.9);
    }
}
