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
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A form button. `grow` makes it take the free width of its row; `kbd` shows
/// a key chip after the label; a disabled button ignores clicks and fades.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    kind: ButtonKind,
    kbd: Option<SharedString>,
    disabled: bool,
    grow: bool,
    on_click: Option<ClickHandler>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, kind: ButtonKind) -> Self {
        Button { id: id.into(), label: label.into(), kind, kbd: None, disabled: false, grow: false, on_click: None }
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

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let primary = self.kind == ButtonKind::Primary;
        // The ink on the amber fill; the canvas color reads on both themes.
        let on_warm = c("canvas");
        let fg = if primary { on_warm } else { c("foreground") };
        let chip_bg = if primary { Hsla { a: 0.14, ..on_warm } } else { c("raised") };
        let chip_fg = if primary { Hsla { a: 0.7, ..on_warm } } else { c("dim") };
        let warm_fill = Hsla { a: 0.62, ..warm() };
        div()
            .id(self.id)
            .flex()
            .items_center()
            .justify_center()
            .gap(z(8.0))
            .h(z(40.0))
            .px(z(16.0))
            .rounded(z(10.0))
            .text_size(z(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .when(self.grow, |d| d.flex_1())
            .when(!self.grow, |d| d.flex_none())
            .when(primary, |d| d.bg(warm_fill))
            .when(!primary, |d| d.border_1().border_color(c("ring")))
            .when(self.disabled, |d| d.opacity(0.45))
            .when(!self.disabled, |d| {
                d.cursor_pointer()
                    .when(primary, |d| d.hover(|s| s.bg(Hsla { a: 0.75, ..warm() })))
                    .when(!primary, |d| d.hover(|s| s.bg(c("hover"))))
                    .when_some(self.on_click, |d, handler| d.on_click(move |event, window, cx| handler(event, window, cx)))
            })
            .child(self.label)
            .when_some(self.kbd, |d, keys| d.child(kbd(keys, chip_fg, chip_bg)))
    }
}

/// A key chip: the shortcut a control answers to, in the colors of the
/// surface it sits on.
pub fn kbd(keys: impl Into<SharedString>, fg: Hsla, bg: Hsla) -> Div {
    div().flex().flex_none().items_center().h(z(20.0)).px(z(6.0)).rounded(z(5.0)).bg(bg).text_color(fg).text_size(z(10.5)).font_weight(FontWeight::NORMAL).child(keys.into())
}
