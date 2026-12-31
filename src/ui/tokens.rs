//! The app's scales for everything that is not a colour: text sizes, corner radii, fades, tints, the
//! sizes of rows and bars, and motion. Colours stay theme tokens (`settings::color`); these are the
//! numbers that go with them. A view names a step here instead of writing a number, so two views
//! that mean the same thing draw the same thing. Mods read the same table from `shell()` (`spec`).
//!
//! The sizes of the shell, trees and sidebar icons stay in `shell`, `tree` and `sidebar_icons`,
//! next to the code that explains them; `size` re-exports the row and icon ones so a row's numbers
//! are in one place, and the bar sizes are `shell::BAR` and its neighbours.

use std::time::Duration;

use gpui::Hsla;
use serde_json::{Value, json};

/// Text sizes, smallest first: five steps plus a heading (Hayden, design doc review question 4).
/// There is no 12 and no 10.5: a form label, a tooltip or an empty list's line is `BODY`, and a key
/// chip or a count is `CAPTION`.
pub mod text {
    /// A row's second line, a hint after a menu item, a timestamp, a key chip, a count.
    pub const CAPTION: f32 = 11.0;
    /// A chip, a section's quiet label, a group row.
    pub const DETAIL: f32 = 11.5;
    /// Rows, menus, buttons, section headers, form labels and tooltips: the app's body text.
    pub const BODY: f32 = 12.5;
    /// What a person types: fields, text areas, a document's prose.
    pub const FIELD: f32 = 13.0;
    /// A dialog's or an empty pane's title.
    pub const TITLE: f32 = 14.0;
    /// A page's, a task's or a document's heading.
    pub const HEADING: f32 = 16.0;
}

/// Corner radii. A pill is `rounded_full`, not a step.
pub mod radius {
    /// A key chip, a drop line's end, a small mark.
    pub const SM: f32 = 4.0;
    /// A 20 px control: a row button, a menu item, a tag suggestion, a key hint.
    pub const CONTROL_SM: f32 = 5.0;
    /// Row buttons, chips, segments, fields.
    pub const MD: f32 = 6.0;
    /// A 28 px control: a button, a field, a text area, a select.
    pub const CONTROL: f32 = 7.0;
    /// Tabs, bar buttons, menus, cards.
    pub const LG: f32 = 8.0;
    /// Popovers.
    pub const XL: f32 = 10.0;
    /// Dialogs and floats.
    pub const DIALOG: f32 = 12.0;
}

/// Opacity for something that stays in its place but steps back. Never hide what can come back:
/// fade it (the skill's "no layout shift").
pub mod fade {
    /// A control that can't act now: faded, with a tooltip that says why.
    pub const DISABLED: f32 = 0.4;
    /// Something that is there but not live: an offline machine's rows, a stale list while it reloads.
    pub const INACTIVE: f32 = 0.55;
    /// A row in hand during a drag (`ui::lifted_row`).
    pub const HELD: f32 = 0.9;
}

/// How strongly a status colour washes the surface behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    /// Barely there: a toast's or a row's background tint.
    Wash,
    /// A chip's or a pill's fill behind text in the same colour.
    Fill,
    /// An edge or a focus ring drawn in the colour.
    Edge,
}

impl Tint {
    pub const ALL: [Tint; 3] = [Tint::Wash, Tint::Fill, Tint::Edge];

    pub fn alpha(self) -> f32 {
        match self {
            Tint::Wash => 0.08,
            Tint::Fill => 0.14,
            Tint::Edge => 0.24,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Tint::Wash => "wash",
            Tint::Fill => "fill",
            Tint::Edge => "edge",
        }
    }
}

/// `color` at a tint's strength, for a fill or an edge in a status colour.
pub fn tint(color: Hsla, level: Tint) -> Hsla {
    Hsla { a: color.a * level.alpha(), ..color }
}

impl Tint {
    pub fn parse(name: &str) -> Option<Tint> {
        Tint::ALL.into_iter().find(|t| t.name() == name)
    }
}

/// `tint` as `#rrggbbaa`, for a mod (`tint(color, level)` in `ktrlr`).
pub fn tint_hex(color: Hsla, level: Tint) -> String {
    let tinted = tint(color, level);
    format!("{}{:02x}", super::button::hex_of(tinted), (tinted.a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// Row and bar sizes.
pub mod size {
    pub use super::super::sidebar_icons::{CHEVRON, HEADER_BUTTON, HEADER_ICON, ROW_BUTTON, ROW_ICON};
    pub use super::super::tree::{ROW_HEIGHT as ROW, STEP as INDENT};

    /// A sidebar section's header band (`ui::section_header`, sidebar's `HEADER_HEIGHT`).
    pub const SECTION_HEADER: f32 = 34.0;
    /// The slot for a section header's count, right-aligned: two digits. It stays when there is no count.
    pub const SECTION_COUNT_SLOT: f32 = 20.0;
    /// The box a terminal row's mark sits in, a shell's `>_` or an agent's icon, so labels line up.
    pub const TERMINAL_MARK_BOX: f32 = ROW_ICON;
    /// A flat list's row with one line (the tasks list).
    pub const LIST_ROW: f32 = 40.0;
    /// A flat list's row with a title and a second line (Runs, the Inbox list).
    pub const LIST_ROW_TALL: f32 = 54.0;
    /// A popover menu's row.
    pub const MENU_ROW: f32 = 28.0;
    /// A quiet label that parts a flat list into groups (the Inbox's days and its Archived row). A row button
    /// (`ROW_BUTTON`) fits in it, so a heading with Mark as read is as tall as one without.
    pub const LIST_HEADING: f32 = 28.0;
    /// A guest's tile: their initials in a disc, in a share's chip and in the rows under it.
    pub const GUEST_TILE: f32 = 22.0;
    /// The initials in that disc. Under the text scale on purpose: at a caption's size two wide letters ("WM") touch the edge.
    pub const GUEST_INITIALS: f32 = 9.0;
    /// The line above a shared conversation's message box that says who types: a guest's tile with room around it.
    pub const TYPING_LINE: f32 = 24.0;
    /// A section's header inside a detail pane (a memory's Feedback, Uses and History), and a row of a table there.
    pub const DETAIL_ROW: f32 = 28.0;
    /// Under a sidebar section's last row: the row's own 4 px gap above the first, mirrored, so a
    /// list sits 4 px from both rules. Hayden (t-cr34cek8): no more room than that around a list.
    pub const SECTION_ROWS_END: f32 = 4.0;
    /// Under an empty section's help line (`ui::empty_hint`), the only place that keeps more room.
    pub const SECTION_HINT_END: f32 = 8.0;
}

/// Durations. The app moves little: a spinner, a fade. Anything new starts from these.
pub mod motion {
    use super::Duration;

    /// Hover and focus changes.
    pub const MICRO: Duration = Duration::from_millis(100);
    /// A state change: a fade in or out, a panel opening.
    pub const SHORT: Duration = Duration::from_millis(200);
    /// One turn of a working spinner.
    pub const SPIN: Duration = Duration::from_millis(900);
    /// One pass of the light over the words of what runs now.
    pub const LIGHT: Duration = Duration::from_millis(2000);
    /// How often the light is drawn. `status_mark::spinner` has the same rate, so the light beside one adds no frames.
    pub const SCENE_FPS: f32 = 30.0;
    /// How long a mark stays on what a link opened (a Settings section), before it fades out over `SHORT`.
    pub const FLASH: Duration = Duration::from_millis(1600);
}

/// The scales as `shell()` gives them to a mod.
pub fn spec() -> Value {
    let tints: serde_json::Map<String, Value> = Tint::ALL.iter().map(|t| (t.name().to_owned(), json!(t.alpha()))).collect();
    json!({
        "text": {
            "caption": text::CAPTION, "detail": text::DETAIL, "body": text::BODY,
            "field": text::FIELD, "title": text::TITLE, "heading": text::HEADING,
        },
        "radius": { "sm": radius::SM, "controlSm": radius::CONTROL_SM, "md": radius::MD, "control": radius::CONTROL, "lg": radius::LG, "xl": radius::XL, "dialog": radius::DIALOG },
        "fade": { "disabled": fade::DISABLED, "inactive": fade::INACTIVE, "held": fade::HELD },
        "tint": tints,
        "row": {
            "tree": size::ROW, "indent": size::INDENT, "sectionHeader": size::SECTION_HEADER,
            "list": size::LIST_ROW, "listTall": size::LIST_ROW_TALL, "menu": size::MENU_ROW,
        },
        "section": super::section::spec(),
        "icon": {
            "row": size::ROW_ICON, "rowButton": size::ROW_BUTTON, "header": size::HEADER_ICON,
            "headerButton": size::HEADER_BUTTON, "chevron": size::CHEVRON,
        },
        "motion": { "micro": motion::MICRO.as_millis() as u64, "short": motion::SHORT.as_millis() as u64, "spin": motion::SPIN.as_millis() as u64, "flash": motion::FLASH.as_millis() as u64 },
    })
}

#[cfg(test)]
mod tests {
    use super::{Tint, fade, radius, text, tint};

    #[test]
    fn a_list_row_is_as_tall_as_a_bar_so_the_bottom_lines_meet_at_the_divider() {
        assert_eq!(super::size::LIST_ROW, crate::ui::shell::BAR);
    }

    #[test]
    fn the_scales_climb() {
        let texts = [text::CAPTION, text::DETAIL, text::BODY, text::FIELD, text::TITLE, text::HEADING];
        assert!(texts.windows(2).all(|w| w[0] < w[1]), "text sizes go smallest first: {texts:?}");
        let radii = [radius::SM, radius::CONTROL_SM, radius::MD, radius::CONTROL, radius::LG, radius::XL, radius::DIALOG];
        assert!(radii.windows(2).all(|w| w[0] < w[1]), "radii go smallest first: {radii:?}");
        let tints = Tint::ALL.map(Tint::alpha);
        assert!(tints.windows(2).all(|w| w[0] < w[1]), "tints go faintest first: {tints:?}");
        assert!(fade::DISABLED < fade::INACTIVE && fade::INACTIVE < fade::HELD);
    }

    #[test]
    fn a_mod_gets_a_tint_as_hex_with_alpha() {
        let blue = gpui::Hsla::from(gpui::rgb(0x2080ff));
        assert_eq!(super::tint_hex(blue, Tint::Fill), "#2080ff24");
        assert_eq!(Tint::parse("wash"), Some(Tint::Wash));
        assert_eq!(Tint::parse("loud"), None);
    }

    #[test]
    fn a_tint_keeps_the_hue_and_scales_the_alpha() {
        let red = gpui::hsla(0.0, 0.8, 0.5, 1.0);
        let fill = tint(red, Tint::Fill);
        assert_eq!((fill.h, fill.s, fill.l), (red.h, red.s, red.l));
        assert_eq!(fill.a, Tint::Fill.alpha());
        assert_eq!(tint(gpui::hsla(0.0, 0.8, 0.5, 0.5), Tint::Fill).a, 0.5 * Tint::Fill.alpha(), "a translucent token stays translucent");
    }
}
