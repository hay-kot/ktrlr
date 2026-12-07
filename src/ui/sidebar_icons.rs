//! One icon spec for the sidebar and every section header (Hayden, t-hz8h3ox3):
//! one size for header actions, one for everything on a row, one fold chevron,
//! and one colour rule. Icons are `dim` at rest and `foreground` with the hover
//! fill. No icon is brighter than its neighbours, except to show a state (a
//! filter that is on, an agent's status). The sheet-side mod reads these sizes from
//! `shell().icon` (`defaults/mods/sheet-side/icons.js`), and
//! `sidebar_icons_follow_one_spec` checks that it keeps no copy and that the sidebar code uses them.

use crate::ui::tokens;
use gpui::*;

use super::icons::{Icon, icon};
use crate::settings::{color as c, z};

/// A section header's action button, square.
pub const HEADER_BUTTON: f32 = 22.0;
/// The icon in a header action button.
pub const HEADER_ICON: f32 = 14.0;
/// A fold chevron, in a header or on a group row.
pub const CHEVRON: f32 = 12.0;
/// A row's action button (+, ⋮, X, Start), square.
pub const ROW_BUTTON: f32 = 20.0;
/// Every icon on a row: its marks (tag, schedule, program), its status, its action buttons.
pub const ROW_ICON: f32 = 14.0;

/// The hover group of one icon button. An SVG draws in its own colour, not
/// its parent's, so the icon brightens through the button's group.
const BUTTON: &str = "sidebar-icon-button";

/// `glyph` at `size`, dim, brighter while its button is hovered.
pub fn button_icon(glyph: Icon, size: f32) -> Svg {
    icon(glyph, size, c("dim")).group_hover(BUTTON, |s| s.text_color(c("foreground")))
}

/// A header action: `glyph` at `HEADER_ICON`, dim, brighter with the hover fill.
pub fn header_button(id: impl Into<ElementId>, glyph: Icon) -> Stateful<Div> {
    header_frame(id).child(button_icon(glyph, HEADER_ICON))
}

/// A header action's box, for an icon that shows a state (`button_icon` otherwise).
pub fn header_frame(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .flex_none()
        .size(z(HEADER_BUTTON))
        .flex()
        .items_center()
        .justify_center()
        .rounded(z(tokens::radius::MD))
        .group(BUTTON)
        .hover(|s| s.bg(c("hover")))
        .cursor_pointer()
}

/// A row's action button: `glyph` at `ROW_ICON`, dim, brighter with the hover fill.
pub fn row_button(id: impl Into<ElementId>, glyph: Icon) -> Stateful<Div> {
    row_frame(id).child(button_icon(glyph, ROW_ICON))
}

/// A row action's box.
pub fn row_frame(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .flex_none()
        .size(z(ROW_BUTTON))
        .flex()
        .items_center()
        .justify_center()
        .rounded(z(tokens::radius::CONTROL_SM))
        .group(BUTTON)
        .hover(|s| s.bg(c("selected")))
}

#[cfg(test)]
mod tests {
    const SHEET_SIDE_SPEC: &str = include_str!("../../defaults/mods/sheet-side/icons.js");

    /// The sidebar's code, Rust and the sheet-side mod's sections, whose icon sizes come from the spec.
    const SIDEBAR_SOURCES: &[(&str, &str)] = &[
        (
            "src/window/session_tree.rs",
            include_str!("../window/session_tree.rs"),
        ),
        (
            "src/drive_view/mod.rs",
            include_str!("../drive_view/mod.rs"),
        ),
        (
            "defaults/mods/sheet-side/main.js",
            include_str!("../../defaults/mods/sheet-side/main.js"),
        ),
        (
            "defaults/mods/sheet-side/terminals.js",
            include_str!("../../defaults/mods/sheet-side/terminals.js"),
        ),
        (
            "defaults/mods/sheet-side/agents.js",
            include_str!("../../defaults/mods/sheet-side/agents.js"),
        ),
        (
            "defaults/mods/sheet-side/spaces.js",
            include_str!("../../defaults/mods/sheet-side/spaces.js"),
        ),
    ];

    /// Where icons.js takes a Rust size from: the `shell().icon` key `tokens::spec` fills.
    fn js_source(name: &str) -> Option<String> {
        let re = regex::Regex::new(&format!(r"export const {name} = icon\.([A-Za-z]+);")).unwrap();
        re.captures(SHEET_SIDE_SPEC).map(|caps| caps[1].to_owned())
    }

    /// Icon calls that size themselves with a number instead of a spec constant.
    fn literal_icon_sizes(source: &str) -> Vec<String> {
        let calls = regex::Regex::new(concat!(
            r"\bicon\([^;]*?,\s*[0-9]+(\.[0-9]+)?\s*[,)]",
            r"|\bspinner\(\s*[0-9]",
            r"|icons::image\([^;]*?z\(\s*[0-9]",
            r#"|svg\([^)]*\)\.size\(\s*[0-9]"#,
        ))
        .unwrap();
        source
            .lines()
            .filter(|line| calls.is_match(line))
            .map(|line| line.trim().to_owned())
            .collect()
    }

    #[test]
    fn sidebar_icons_follow_one_spec() {
        let spec = crate::ui::tokens::spec();
        for name in [
            "HEADER_BUTTON",
            "HEADER_ICON",
            "CHEVRON",
            "ROW_BUTTON",
            "ROW_ICON",
        ] {
            let key = js_source(name).unwrap_or_else(|| {
                panic!("icons.js {name} must read shell().icon, not keep its own number")
            });
            assert!(
                spec["icon"][&key].is_number(),
                "icons.js {name} reads shell().icon.{key}, which tokens::spec does not give"
            );
        }
        let found: Vec<String> = SIDEBAR_SOURCES
            .iter()
            .flat_map(|(file, source)| {
                literal_icon_sizes(source)
                    .into_iter()
                    .map(move |line| format!("{file}: {line}"))
            })
            .collect();
        assert!(
            found.is_empty(),
            "sidebar icons take their size from sidebar_icons.rs or sheet-side/icons.js, not a number:\n{}",
            found.join("\n")
        );
    }

    #[test]
    fn a_literal_icon_size_is_found() {
        assert_eq!(
            literal_icon_sizes(r#".child(icon(Icon::Plus, 13.0, c("dim")))"#).len(),
            1
        );
        assert_eq!(
            literal_icon_sizes(r#".child(svg("icons/ui/close.svg").size(10))"#).len(),
            1
        );
        assert_eq!(
            literal_icon_sizes(r#".child(icon("chevron-down", 12))"#).len(),
            1
        );
        assert_eq!(
            literal_icon_sizes(r#".child(icons::image(icon, z(14.0)))"#).len(),
            1
        );
        assert!(literal_icon_sizes(r#".child(icon(Icon::Plus, ROW_ICON, c("dim")))"#).is_empty());
        assert!(literal_icon_sizes(r#".child(svg("x.svg").size(ROW_ICON))"#).is_empty());
    }
}
