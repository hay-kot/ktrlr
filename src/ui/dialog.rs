use crate::ui::tokens;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::button::Button;
use super::{Icon, icon, icon_button, warm};
use crate::settings::{color as c, z};

/// Above the window's other overlays and menus; a select's popover goes higher.
pub const DIALOG_PRIORITY: usize = 20;
const FORM_WIDTH: f32 = 520.0;
const NARROW_WIDTH: f32 = 400.0;

type DismissHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// A modal dialog: a dim scrim with the panel centered on it. The panel has a
/// header (an icon tile, the title, and trailing controls beside a close
/// button), a body of stacked fields, an optional error band, and a footer
/// band for the buttons. A click on the scrim calls `on_dismiss`, as does the
/// close button; Esc is the owner's to handle, since it may close a popover
/// first. It draws deferred, so it needs no place in the layout.
///
/// A form (New Session, Edit) is 520px wide and its primary button may grow
/// to fill the footer. `.narrow()` is for a confirm: a short question at 400px
/// with both buttons sized to their labels at the right of the footer.
#[derive(IntoElement)]
pub struct Dialog {
    id: ElementId,
    title: SharedString,
    subtitle: Option<SharedString>,
    icon: Icon,
    trailing: Vec<AnyElement>,
    body: Vec<AnyElement>,
    error: Option<AnyElement>,
    actions: Option<(Option<Button>, Button)>,
    on_dismiss: Option<DismissHandler>,
    narrow: bool,
    danger: bool,
}

impl Dialog {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>, icon: Icon) -> Self {
        Dialog { id: id.into(), title: title.into(), subtitle: None, icon, trailing: Vec::new(), body: Vec::new(), error: None, actions: None, on_dismiss: None, narrow: false, danger: false }
    }

    /// Dim text right after the title, such as the repository a dialog is about. It gives way before the title does.
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// A control in the header, left of the close button.
    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing.push(element.into_any_element());
        self
    }

    pub fn child(mut self, element: impl IntoElement) -> Self {
        self.body.push(element.into_any_element());
        self
    }

    /// The band above the footer; build it with `form::error_band`.
    pub fn error(mut self, band: Option<impl IntoElement>) -> Self {
        self.error = band.map(IntoElement::into_any_element);
        self
    }

    /// The footer's buttons. Every dialog orders them the same way, as macOS
    /// does: Cancel on the left, the primary action on the right (hc-ikq30o6j).
    /// Taking both here keeps a dialog from choosing its own order.
    pub fn actions(mut self, cancel: Button, primary: Button) -> Self {
        self.actions = Some((Some(cancel), primary));
        self
    }

    /// A footer with the one action there is: a dialog that only reports something ends with "Done", and what else it can do is
    /// in its body.
    pub fn only_action(mut self, primary: Button) -> Self {
        self.actions = Some((None, primary));
        self
    }

    pub fn narrow(mut self) -> Self {
        self.narrow = true;
        self
    }

    /// Whether the dialog deletes or removes something: then its header tile and its primary take
    /// `danger`, so Enter never lands on a warm button that destroys.
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    pub fn on_dismiss(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(handler));
        self
    }
}

/// What a key does in a dialog: Esc cancels, Enter takes the primary action.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    Cancel,
    Confirm,
}

/// The dialog keys, for the owner's keystroke interceptor (`Dialog` has no focus of its own).
/// `enter_types`: a text area has the keys and Enter types a newline, so Cmd+Enter (Ctrl+Enter
/// off macOS) confirms instead.
pub fn key_answer(key: &str, modifiers: &Modifiers, enter_types: bool) -> Option<Answer> {
    let secondary = if cfg!(target_os = "macos") { modifiers.platform } else { modifiers.control };
    match key {
        "escape" if !modifiers.modified() => Some(Answer::Cancel),
        "enter" if !enter_types && !modifiers.modified() => Some(Answer::Confirm),
        "enter" if enter_types && secondary && !modifiers.alt && !modifiers.shift => Some(Answer::Confirm),
        _ => None,
    }
}

impl RenderOnce for Dialog {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let narrow = self.narrow;
        let (tile, glyph) = if self.danger { (super::danger(), super::danger()) } else { (warm(), c("focus")) };
        let danger = self.danger;
        let actions = self
            .actions
            .map(|(cancel, primary)| (cancel, if danger { primary.destructive() } else { primary }))
            .map(|(cancel, primary)| if narrow { (cancel.map(Button::fit), primary.fit()) } else { (cancel.map(Button::fit), primary.grow()) });
        let (title_selector, subtitle_selector, has_subtitle) = (format!("{}-title", self.id), format!("{}-subtitle", self.id), self.subtitle.is_some());
        let dismiss = self.on_dismiss;
        let close = dismiss.clone();
        let scrim_dismiss = dismiss;
        let header = div()
            .flex()
            .items_center()
            .gap(z(12.0))
            .h(z(62.0))
            .px(z(20.0))
            .border_b_1()
            .border_color(c("border"))
            // The glyph in `focus`, the accent's ink: the warm fill itself is too pale for a glyph on a light theme.
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(z(28.0))
                    .rounded(z(tokens::radius::LG))
                    .bg(Hsla { a: 0.2, ..tile })
                    .border_1()
                    .border_color(Hsla { a: 0.34, ..tile })
                    .child(icon(self.icon, 15.0, glyph)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_baseline()
                    .gap(z(8.0))
                    .child(
                        div()
                            .debug_selector(move || title_selector)
                            .min_w_0()
                            .when(has_subtitle, |d| d.flex_none())
                            .text_size(z(tokens::text::TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c("foreground"))
                            .child(self.title),
                    )
                    .when_some(self.subtitle, |d, subtitle| {
                        d.child(div().debug_selector(move || subtitle_selector).min_w_0().truncate().text_size(z(tokens::text::BODY)).text_color(c("dim")).child(subtitle))
                    }),
            )
            .children(self.trailing)
            .child(icon_button("dialog-close", Icon::Close, false).when_some(close, |d, close| d.on_click(move |_, window, cx| close(window, cx))));
        let selector = self.id.to_string();
        let panel = div()
            .debug_selector(move || selector)
            .id(self.id)
            .occlude()
            .flex()
            .flex_col()
            .w(z(if narrow { NARROW_WIDTH } else { FORM_WIDTH }))
            .max_w(relative(0.94))
            .rounded(z(tokens::radius::DIALOG))
            .border_1()
            .border_color(c("panel_border"))
            .bg(c("popover"))
            .shadow_lg()
            .text_color(c("foreground"))
            .child(header)
            .child(div().flex().flex_col().gap(z(16.0)).p(z(20.0)).children(self.body))
            .children(self.error)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(12.0))
                    .px(z(20.0))
                    .py(z(16.0))
                    .border_t_1()
                    .border_color(c("border"))
                    .rounded_b(z(12.0))
                    .when(narrow, |d| d.justify_end())
                    .when_some(actions, |d, (cancel, primary)| d.children(cancel).child(primary)),
            );
        deferred(
            div()
                .id("dialog-scrim")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(c("scrim"))
                .occlude()
                .when_some(scrim_dismiss, |d, dismiss| d.on_mouse_down(MouseButton::Left, move |_, window, cx| dismiss(window, cx)))
                .child(panel),
        )
        .with_priority(DIALOG_PRIORITY)
    }
}

#[cfg(test)]
mod tests {
    use super::{Answer, Dialog, key_answer};
    use crate::ui::{Button, ButtonKind, Icon};
    use gpui::{Context, IntoElement, Modifiers, Render, TestAppContext, VisualTestContext, Window, div, prelude::*};

    #[test]
    fn esc_cancels_and_enter_confirms_unless_a_text_area_types_it() {
        let none = Modifiers::default();
        let send = if cfg!(target_os = "macos") { Modifiers { platform: true, ..Default::default() } } else { Modifiers { control: true, ..Default::default() } };
        assert_eq!(key_answer("escape", &none, false), Some(Answer::Cancel));
        assert_eq!(key_answer("enter", &none, false), Some(Answer::Confirm));
        assert_eq!(key_answer("enter", &send, false), None);
        assert_eq!(key_answer("enter", &none, true), None, "Enter types a newline");
        assert_eq!(key_answer("enter", &send, true), Some(Answer::Confirm));
        assert_eq!(key_answer("escape", &none, true), Some(Answer::Cancel));
        assert_eq!(key_answer("x", &none, false), None);
    }

    struct Shown {
        narrow: bool,
        subtitle: Option<&'static str>,
    }

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let dialog = Dialog::new("shown", "Title", Icon::Ban).actions(Button::new("shown-cancel", "Cancel", ButtonKind::Secondary), Button::new("shown-ok", "Go", ButtonKind::Primary));
            let dialog = match self.subtitle {
                Some(subtitle) => dialog.subtitle(subtitle),
                None => dialog,
            };
            div().size_full().child(if self.narrow { dialog.narrow() } else { dialog })
        }
    }

    #[gpui::test]
    fn a_form_dialog_fills_its_footer_with_the_primary_and_a_narrow_one_keeps_both_right(cx: &mut TestAppContext) {
        for narrow in [false, true] {
            let window = cx.add_window(|_, _| Shown { narrow, subtitle: None });
            let mut context = VisualTestContext::from_window(window.into(), cx);
            context.run_until_parked();
            context.update(|window, cx| window.draw(cx).clear(cx));
            let panel = context.debug_bounds("shown").expect("panel drawn");
            let cancel = context.debug_bounds("shown-cancel").expect("cancel drawn");
            let ok = context.debug_bounds("shown-ok").expect("primary drawn");
            assert!(cancel.right() < ok.left(), "Cancel left of the primary");
            let inset = panel.right() - ok.right();
            assert!(inset < gpui::px(24.0), "the primary ends at the footer's right padding: {inset:?}");
            if narrow {
                assert!(ok.size.width < gpui::px(100.0), "a narrow dialog's primary fits its label: {ok:?}");
                assert!(cancel.left() - panel.left() > gpui::px(100.0), "both sit at the right: {cancel:?}");
            } else {
                assert!(ok.size.width > cancel.size.width * 2.0, "the primary fills the footer: {ok:?} {cancel:?}");
                assert!(cancel.left() - panel.left() < gpui::px(24.0), "Cancel starts at the left: {cancel:?}");
            }
        }
    }

    struct Reports;

    impl Render for Reports {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(Dialog::new("report", "Title", Icon::Ban).only_action(Button::new("report-done", "Done", ButtonKind::Primary)))
        }
    }

    #[gpui::test]
    fn a_dialog_with_one_action_fills_its_footer_with_it(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Reports);
        let mut context = VisualTestContext::from_window(window.into(), cx);
        context.run_until_parked();
        context.update(|window, cx| window.draw(cx).clear(cx));
        let panel = context.debug_bounds("report").expect("panel drawn");
        let done = context.debug_bounds("report-done").expect("the action is drawn");
        assert!(done.size.width > panel.size.width / 2.0, "the one action fills the footer: {done:?} {panel:?}");
    }

    #[gpui::test]
    fn a_subtitle_follows_the_title_and_leaves_the_close_button_alone(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Shown { narrow: false, subtitle: Some("acme/web") });
        let mut context = VisualTestContext::from_window(window.into(), cx);
        context.run_until_parked();
        context.update(|window, cx| window.draw(cx).clear(cx));
        let panel = context.debug_bounds("shown").expect("panel drawn");
        let title = context.debug_bounds("shown-title").expect("title drawn");
        let subtitle = context.debug_bounds("shown-subtitle").expect("subtitle drawn");
        let gap = subtitle.left() - title.right();
        assert!(gap > gpui::px(0.0) && gap < gpui::px(16.0), "the subtitle sits right after the title: {title:?} {subtitle:?}");
        assert!(panel.right() - subtitle.right() > gpui::px(60.0), "the subtitle does not sit beside the close button: {subtitle:?} {panel:?}");

        let window = cx.add_window(|_, _| Shown { narrow: false, subtitle: None });
        let mut context = VisualTestContext::from_window(window.into(), cx);
        context.run_until_parked();
        context.update(|window, cx| window.draw(cx).clear(cx));
        assert!(context.debug_bounds("shown-subtitle").is_none(), "no subtitle, none drawn");
    }
}
