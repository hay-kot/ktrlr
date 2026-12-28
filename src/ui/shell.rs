//! The window's shell, one spec for every page (t-ax8lu2ht): the page bar and
//! every bar right under it (the sidebar's filter row, a pane's tab bar, the
//! Tasks toolbar, Drive's top bar) are `BAR` tall, so their bottom lines meet
//! across the sidebar divider. Page tabs and pane tabs share one tab: `TAB`
//! tall, `TAB_RADIUS` round, the `tab_selected` fill when selected and
//! `tab_hover` under the pointer. Mods read the same numbers from `shell()`,
//! and a test holds the shipped layouts to `BAR`.

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use crate::settings::{color as c, z};

/// The page bar, and every bar under it that starts a column.
pub const BAR: f32 = 40.0;
/// A page's sidebar by default: the Code sidebar (`code.json`, `DEFAULT_SIDEBAR_WIDTH` in sidebar), Drive's tree
/// and the Runs list, so the divider sits in one place as you change pages.
pub const SIDEBAR: f32 = 268.0;
/// Every bar along the window's bottom edge (the sidebar footer, a session's status bar), so their top lines meet
/// across the sidebar divider as the bars under the page bar do.
pub const FOOTER: f32 = 32.0;
/// A bar's padding at each end.
pub const BAR_PAD: f32 = 12.0;
pub const TAB: f32 = 28.0;
pub const TAB_RADIUS: f32 = 8.0;

/// A page-bar icon button (the bell, a mod's counted button): as tall as a tab, square, its icon centred.
pub const BUTTON: f32 = TAB;
pub const BUTTON_RADIUS: f32 = TAB_RADIUS;
pub const BUTTON_ICON: f32 = 15.0;
/// The one gap between two buttons at the page bar's right end, ktrlr's own and the slot mods' alike, and between the
/// mods in the sidebar footer.
pub const BUTTON_GAP: f32 = 4.0;
/// The room between the last button and the end of its bar (the page bar's right end, the footer's left).
pub const BAR_EDGE: f32 = 8.0;
/// A bar button with text beside its icon: the padding at each side and the gap between icon and text.
pub const BUTTON_TEXT_PAD: f32 = 7.0;
pub const BUTTON_TEXT_GAP: f32 = 5.0;
/// A button's count, over the icon's top-right corner, never beside it: every counted button in the bar keeps the same
/// width and centre line (t-myurbraa). Its left edge is fixed just right of the icon's centre, so a wider count ("99+")
/// grows to the right, past the button's edge, instead of over the icon.
pub const BADGE: f32 = 14.0;
pub const BADGE_TEXT: f32 = 9.0;
pub const BADGE_PAD: f32 = 2.0;
pub const BADGE_TOP: f32 = 2.0;
/// With "99+" the badge ends inside the page bar's 8 px end padding: further right, the bar clips it.
pub const BADGE_LEFT: f32 = 14.0;

/// What `shell()` gives a mod.
pub fn spec() -> serde_json::Value {
    let mut spec = serde_json::json!({
        "bar": BAR,
        "tab": { "height": TAB, "radius": TAB_RADIUS },
        "button": { "size": BUTTON, "radius": BUTTON_RADIUS, "icon": BUTTON_ICON, "gap": BUTTON_GAP, "edge": BAR_EDGE },
        "badge": { "height": BADGE, "text": BADGE_TEXT, "top": BADGE_TOP, "left": BADGE_LEFT },
        "status": crate::status::spec(),
        "switch": super::switch::spec(),
        "setting": super::setting::spec(),
    });
    if let (Some(spec), serde_json::Value::Object(scales)) = (spec.as_object_mut(), super::tokens::spec()) {
        spec.extend(scales);
    }
    spec
}

/// A bar under the page bar (a toolbar, a list's search row, a pane's header): `BAR` tall whatever it
/// holds, so its bottom line meets the next column's. It never grows: a row that can run out of room
/// scrolls or truncates instead of wrapping.
pub fn bar() -> Div {
    div().flex().flex_none().items_center().gap(z(8.0)).h(z(BAR)).px(z(BAR_PAD)).border_b_1().border_color(c("border")).overflow_hidden()
}

/// How a bar button's icon reads: muted, or the theme's `danger` red for something that is wrong.
#[derive(Clone, Copy, PartialEq)]
pub enum ButtonTone {
    Plain,
    Danger,
}

/// The page bar's one icon button. `icon` is an asset path (`mods/<mod>/<name>.svg`). The count's badge is always
/// there and fades out at 0, so a count that comes and goes never moves the bar. Clicks belong to the caller.
/// `text` (a mod's short reading, "42%") sits right of the icon in the icon's ink; the button is at least as wide as
/// both and as wide as its parent.
pub fn bar_button(id: impl Into<SharedString>, icon: &str, label: impl Into<SharedString>, count: usize, enabled: bool, tone: ButtonTone, text: Option<SharedString>) -> Stateful<Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    let ink = match tone {
        ButtonTone::Danger => c("danger"),
        ButtonTone::Plain if enabled => c("muted"),
        ButtonTone::Plain => c("dim"),
    };
    let brightens = enabled && tone == ButtonTone::Plain;
    let group = SharedString::from(format!("{id}-group"));
    let selector = id.to_string();
    let button = div().id(id).debug_selector(move || selector).group(group.clone()).relative().flex_none().flex().items_center().justify_center().rounded(z(BUTTON_RADIUS));
    let button = match &text {
        // As wide as its parent, so in a slot it is the mod's `slot_width` and its hover fill ends where the next gap
        // starts, whatever the reading is now. A mod's root is no flex row, so flex_grow would not reach the slot.
        Some(_) => button.w_full().flex_shrink_0().h(z(BUTTON)).min_w(z(BUTTON)).px(z(BUTTON_TEXT_PAD)).gap(z(BUTTON_TEXT_GAP)),
        None => button.size(z(BUTTON)),
    };
    button
        .tooltip(move |_, cx| cx.new(|_| super::Tip(label.clone())).into())
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(c("hover"))))
        .child(
            svg().path(ktrlr_shell::AppAssets::cache_key(icon)).flex_none().size(z(BUTTON_ICON)).text_color(ink).when(brightens, |s| s.group_hover(group.clone(), |s| s.text_color(c("foreground")))),
        )
        .when_some(text, |d, text| {
            d.child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(z(super::tokens::text::DETAIL))
                    .text_color(ink)
                    .when(brightens, |s| s.group_hover(group.clone(), |s| s.text_color(c("foreground"))))
                    .child(text),
            )
        })
        .child(badge(count))
}

/// A bar button's count: the one size and place for every counted button in the bar.
pub fn badge(count: usize) -> Div {
    div()
        .absolute()
        .top(z(BADGE_TOP))
        .left(z(BADGE_LEFT))
        .h(z(BADGE))
        .min_w(z(BADGE))
        .px(z(BADGE_PAD))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(c("badge"))
        .text_color(c("badge_foreground"))
        .text_size(z(BADGE_TEXT))
        .font_weight(FontWeight::SEMIBOLD)
        .opacity(if count > 0 { 1.0 } else { 0.0 })
        .child(badge_text(count))
}

pub(crate) fn badge_text(count: usize) -> String {
    if count > 99 { "99+".to_owned() } else { count.to_string() }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::{BAR, FOOTER, SIDEBAR, badge_text};

    #[test]
    fn a_badge_shows_up_to_two_digits_then_99_plus() {
        assert_eq!([0, 7, 42, 99, 100, 250].map(badge_text), ["0", "7", "42", "99", "99+", "99+"]);
    }

    /// Every block of a shipped page layout that is a bar of the shell: the top bar, a sidebar's filter row, a column's
    /// tab bar, and the footers along the bottom edge.
    fn bars(node: &Value, out: &mut Vec<(String, f64)>) {
        let id = node.get("id").and_then(Value::as_str).unwrap_or_default();
        if matches!(id, "topbar" | "filter" | "tabs" | "sidebar-footer" | "session-status")
            && let Some(px) = node.pointer("/size/px").and_then(Value::as_f64)
        {
            out.push((id.to_owned(), px));
        }
        for child in node.get("children").and_then(Value::as_array).into_iter().flatten() {
            bars(child, out);
        }
    }

    #[test]
    fn the_code_sidebar_and_the_sidebar_mod_default_are_the_shell_sidebar() {
        let code: Value = serde_json::from_str(include_str!("../../defaults/layouts/code.json")).unwrap();
        fn find<'a>(node: &'a Value, id: &str) -> Option<&'a Value> {
            if node.get("id").and_then(Value::as_str) == Some(id) {
                return Some(node);
            }
            node.get("children").and_then(Value::as_array)?.iter().find_map(|c| find(c, id))
        }
        let px = find(&code, "sidebar").and_then(|s| s.pointer("/size/px")).and_then(Value::as_f64).unwrap();
        assert_eq!(px as f32, SIDEBAR, "code.json sidebar");
        let js = include_str!("../../defaults/ktrlr-ui/ktrlr-ui.js");
        assert!(js.contains(&format!("DEFAULT_SIDEBAR_WIDTH = {SIDEBAR};")), "ktrlr-ui's DEFAULT_SIDEBAR_WIDTH is {SIDEBAR}");
    }

    #[test]
    fn shipped_page_layouts_use_the_shell_bar() {
        let pages = [
            ("code", include_str!("../../defaults/layouts/code.json")),
            ("share", include_str!("../../defaults/layouts/share.json")),
            ("tasks", include_str!("../../defaults/layouts/tasks.json")),
            ("drive", include_str!("../../defaults/layouts/drive.json")),
            ("runs", include_str!("../../defaults/layouts/runs.json")),
        ];
        for (name, text) in pages {
            let mut found = Vec::new();
            bars(&serde_json::from_str(text).unwrap(), &mut found);
            assert!(found.iter().any(|(id, _)| id == "topbar"), "{name} has no topbar");
            for (id, px) in found {
                let (want, what) = if matches!(id.as_str(), "sidebar-footer" | "session-status") { (FOOTER, "FOOTER") } else { (BAR, "BAR") };
                assert_eq!(px as f32, want, "{name}.json {id} is {px}px, not ui::shell::{what}");
            }
        }
    }

    /// t-5fcz3u5c: the page bar ends in the same 1 px `border` line as the sidebar edge, not a shade change,
    /// so the bars under it (the filter row, the tab row, a page's toolbar) sit under a real line.
    #[test]
    fn shipped_page_layouts_draw_a_line_under_the_page_bar() {
        let pages = [
            ("code", include_str!("../../defaults/layouts/code.json")),
            ("share", include_str!("../../defaults/layouts/share.json")),
            ("tasks", include_str!("../../defaults/layouts/tasks.json")),
            ("drive", include_str!("../../defaults/layouts/drive.json")),
            ("runs", include_str!("../../defaults/layouts/runs.json")),
        ];
        for (name, text) in pages {
            let root: Value = serde_json::from_str(text).unwrap();
            assert_eq!(root["children"][0]["id"], "topbar", "{name}.json starts with the page bar");
            assert_eq!(root["divider"], serde_json::json!({ "width": 1, "color": "border" }), "{name}.json root divider");
        }
    }
}
