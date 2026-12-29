//! Layout primitives: a tree of blocks and containers.
//! A node is a block (terminal, mod, or the active tab) or a
//! container (row, column, stack). Pure data + tree operations, so the
//! rules are testable without a window.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

mod option_sets;
pub(crate) use option_sets::Projection;

/// What a block shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Content {
    Terminal {
        terminal: String,
    },
    Mod {
        #[serde(rename = "mod")]
        name: String,
        #[serde(default, skip_serializing_if = "Value::is_null")]
        props: Value,
    },
    /// A tab's terminals as it arranges them (`"active"`: the selected one),
    /// each pane wrapped as `pane` says.
    Panes {
        panes: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<PaneFrame>,
    },
    /// An agent's terminal, full size (`"focused"`: the selected agent).
    Agent {
        agent: String,
    },
    /// A first-party view the app draws itself (`"sessions"`: the coding-sessions
    /// tree; `"tasks"`). In a tab it is a pane like a terminal, and `props` says
    /// what it shows and on which machine (`{"machine", "scope"}`).
    View {
        view: String,
        #[serde(default, skip_serializing_if = "Value::is_null")]
        props: Value,
    },
    /// A place mods fill: every mod whose `mod.json` names this slot shows here
    /// side by side (`"bar"`: the page bar's right end; `"footer"`: the
    /// sidebar's footer). A `slot_width` mod is that wide and the slot spaces
    /// it; a `slot_size` mod is a whole cell that pads itself. Expanded when the
    /// layout is shown, never written back.
    Slot {
        slot: String,
    },
}

/// Below this a sidebar is folded to its rail: sessions as marks, no tree, no
/// footer mods. Mods read the same number through `expanded` in ktrlr-ui.
pub(crate) const RAIL: f32 = 160.0;

/// A mod that fills a layout slot (mod.json `slot`).
#[derive(Clone, Debug, PartialEq)]
pub struct SlotMod {
    pub name: String,
    pub width: f32,
    /// `slot_size`: the width is the mod's whole cell and the mod pads itself, so the
    /// slot adds no gap beside it. Otherwise (`slot_width`) the width is its content,
    /// and the slot puts `shell::BUTTON_GAP` before it.
    pub cell: bool,
}

/// The room a slot keeps at its ends, so the mods in it and the buttons beside it
/// are one row with one gap (`shell::BUTTON_GAP`) and one end (`shell::BAR_EDGE`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct SlotEnds {
    /// Before the first mod, when that mod is spaced by the slot.
    lead: f32,
    /// Before the first mod, when it pads itself (`slot_size`).
    cell_lead: f32,
    /// After the last mod, when that mod is spaced by the slot.
    trail: f32,
    /// What an empty slot keeps: its end, or nothing (None: it hides).
    empty: Option<f32>,
}

impl SlotEnds {
    fn of(slot: &str) -> Self {
        use crate::ui::shell::{BAR_EDGE, BUTTON_GAP};
        match slot {
            // The page bar mod ends at its last button and leaves the bar's end to
            // this slot (page-bar's main.js). A `slot_size` mod keeps the 8 px the
            // bar had before it, so one that is not updated sits where it did.
            "bar" => SlotEnds { lead: BUTTON_GAP, cell_lead: BAR_EDGE, trail: BAR_EDGE, empty: Some(BAR_EDGE) },
            // The sidebar footer: mods from its left end, the gear at its right.
            "footer" => SlotEnds { lead: BAR_EDGE, cell_lead: BAR_EDGE, trail: 0.0, empty: None },
            _ => SlotEnds { lead: 0.0, cell_lead: 0.0, trail: 0.0, empty: None },
        }
    }
}

/// Turns a slot block into a row of its mods with the room between them, keeping
/// only the mods that fit `room` (whole, in order).
fn expand_slot(node: &mut Node, slot: &str, mods: Vec<SlotMod>, room: Option<f32>) {
    let ends = SlotEnds::of(slot);
    let before = |i: usize, m: &SlotMod| match (i, m.cell) {
        (0, false) => ends.lead,
        (0, true) => ends.cell_lead,
        (_, false) => crate::ui::shell::BUTTON_GAP,
        (_, true) => 0.0,
    };
    let after = |m: &SlotMod| if m.cell { 0.0 } else { ends.trail };
    let mut kept = 0;
    let mut width = 0.0;
    for (i, m) in mods.iter().enumerate() {
        let next = width + before(i, m) + m.width;
        if room.is_some_and(|room| next + after(m) > room) {
            break;
        }
        width = next;
        kept = i + 1;
    }
    let mut children = Vec::new();
    let spacer = |id: String, px: f32| {
        let mut gap = Node::container(id, Axis::Row, vec![]);
        gap.size = Some(Size::Px { px });
        gap
    };
    for (i, m) in mods.into_iter().take(kept).enumerate() {
        let lead = before(i, &m);
        if lead > 0.0 {
            children.push(spacer(format!("{}-gap-{i}", node.id), lead));
        }
        let mut block = Node::block(format!("{}-{}", node.id, m.name), Content::Mod { name: m.name.clone(), props: serde_json::json!({ "slot": slot }) });
        block.size = Some(Size::Px { px: m.width });
        children.push(block);
        if i + 1 == kept && after(&m) > 0.0 {
            width += after(&m);
            children.push(spacer(format!("{}-end", node.id), after(&m)));
        }
    }
    if children.is_empty()
        && let Some(end) = ends.empty
    {
        width = end;
        children.push(spacer(format!("{}-end", node.id), end));
    }
    node.hidden |= children.is_empty();
    node.kind = Kind::Row { children };
    node.size = Some(Size::Px { px: width });
    // Each mod keeps its own width: two side by side are not a split to drag.
    node.resizable = Some(false);
}

/// Which side of its node a floating block sits on. Left/right make it
/// vertical, top/bottom horizontal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Top,
    #[default]
    Right,
    Bottom,
    Left,
}

impl Edge {
    pub fn vertical(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }
}

/// Where along its edge a floating block sits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    Start,
    #[default]
    Center,
    End,
}

/// A block floating over a node, snapped to one of its edges. People drag it
/// to another edge or corner; it sizes to its content.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Float {
    pub id: String,
    pub content: Content,
    #[serde(default)]
    pub edge: Edge,
    #[serde(default)]
    pub align: Align,
    /// On a side edge: a drawer showing this many px next to the edge until
    /// hovered, then sliding fully open. None: always fully shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peek: Option<f32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Size {
    Px { px: f32 },
    Weight { weight: f32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Line {
    #[serde(default = "one")]
    pub width: f32,
    #[serde(default = "border_token")]
    pub color: String,
}

/// `hover` shows while the pointer is over a resizable edge, `active` while
/// dragging it; both default to the theme's drag color (`settings::DRAG`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Divider {
    #[serde(default = "one")]
    pub width: f32,
    #[serde(default = "border_token")]
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hover: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
}

impl Divider {
    pub fn color_for(&self, hovered: bool, dragging: bool) -> &str {
        let drag = crate::settings::DRAG;
        if dragging {
            return self.active.as_deref().or(self.hover.as_deref()).unwrap_or(drag);
        }
        if hovered {
            return self.hover.as_deref().unwrap_or(drag);
        }
        &self.color
    }
}

fn one() -> f32 {
    1.0
}
fn border_token() -> String {
    "border".into()
}

/// What a node is painted with: a color (theme name or `#rrggbb[aa]`), a
/// two-color gradient at an angle, or an image from the app's home folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Background {
    Color(String),
    Gradient {
        gradient: [String; 2],
        /// Degrees, CSS-style: 180 runs top to bottom.
        #[serde(default = "down")]
        angle: f32,
    },
    Image {
        image: String,
        #[serde(default)]
        fit: Fit,
    },
}

fn down() -> f32 {
    180.0
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    #[default]
    Cover,
    Contain,
}

/// Space inside a node's edge, px: one number, or `[vertical, horizontal]`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Padding {
    All(f32),
    Axes([f32; 2]),
}

impl Padding {
    /// (vertical, horizontal)
    pub fn axes(self) -> (f32, f32) {
        match self {
            Padding::All(v) => (v, v),
            Padding::Axes([y, x]) => (y, x),
        }
    }
}

/// Layout look cascades down the tree: the nearest node setting a field wins.
/// Unset root fields fall back to settings.json.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Look {
    /// A preset or a file in themes/, or one for light and one for dark.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeChoice>,
    /// Any theme color by name, `#rrggbb` or `#rrggbbaa`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<std::collections::BTreeMap<String, String>>,
    /// The terminals' font and size (px at zoom 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    /// The terminals' text weight, 100 to 900.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<u16>,
    /// The terminals' bold text weight, 100 to 900.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_weight_bold: Option<u16>,
    /// Cell height multiplier, 0.8..2 (1 keeps the font's natural rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_line_height: Option<f32>,
    /// Cell width multiplier, 0.8..2 (1 keeps the font's natural columns).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_cell_width: Option<f32>,
    /// Wheel and trackpad scroll multiplier, 0.1..5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_scroll_speed: Option<f32>,
    /// The mods' font.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_font: Option<String>,
    /// Space between a terminal's edge and its text, px: [x, y].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_padding: Option<[f32; 2]>,
    /// 0..1: below 1, what's behind a terminal shows through its background.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_opacity: Option<f32>,
}

/// A layout's theme: one name, or a pair the system's appearance (or the
/// person's `appearance`) picks from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ThemeChoice {
    One(String),
    Pair { light: String, dark: String },
}

impl ThemeChoice {
    pub fn pick(&self, dark: bool) -> &str {
        match self {
            ThemeChoice::One(n) => n,
            ThemeChoice::Pair { light, dark: d } => {
                if dark {
                    d
                } else {
                    light
                }
            }
        }
    }
}

/// How a focused node (one containing the focused block) looks instead.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FocusLook {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<Line>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HeaderContent {
    /// `"tabs"`: Ktrlr's plain built-in tab strip (fallback).
    Builtin(String),
    Mod {
        #[serde(rename = "mod")]
        name: String,
        #[serde(default, skip_serializing_if = "Value::is_null")]
        props: Value,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Header {
    pub content: HeaderContent,
    /// `always` (default) or `hover`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reveal: Option<String>,
    /// Height in px (default 30).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    /// `top` (default) or `bottom`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    /// Paint the program's background under the header when one is resolved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub program_background: bool,
}

impl Header {
    pub fn hover(&self) -> bool {
        self.reveal.as_deref() == Some("hover")
    }

    pub fn bottom(&self) -> bool {
        self.position.as_deref() == Some("bottom")
    }
}

/// How a layout wraps each pane of the tab it shows: a look, and a
/// header mod per pane (told its `pane` and `terminal` in props).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PaneFrame {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<Header>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    /// `sm`, `md` or `lg`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<Line>,
    /// The border while the pane has focus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<Line>,
    /// Whether to draw the focus line when the tab has one pane or is zoomed (default: true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_lone: Option<bool>,
    /// How much a pane fades while another pane of its tab is selected, 0 to
    /// 1: the terminal's background colour painted over it at that opacity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub veil: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
    /// Rounded edges over the square frame, against the tab block's background.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corners: Option<Corners>,
    /// Space between panes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<f32>,
    /// Frame a tab's only pane too (default: only when it's split).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lone: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Kind {
    Block {
        content: Content,
    },
    Row {
        children: Vec<Node>,
    },
    Column {
        children: Vec<Node>,
    },
    Stack {
        children: Vec<Node>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        header: Option<Header>,
    },
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Who draws the window's title bar (the root node says).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Titlebar {
    /// The system's (on macOS, an empty strip the window buttons sit in).
    #[default]
    System,
    /// None: the layout draws its own, with `window_drag` nodes.
    #[serde(rename = "none")]
    Layout,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClonedFrom {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Corners {
    #[serde(deserialize_with = "corner_radii")]
    pub radii: [f32; 4],
    pub outside: String,
}

fn corner_radii<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<[f32; 4], D::Error> {
    let radii = <[f32; 4]>::deserialize(deserializer)?;
    if radii.iter().any(|r| !r.is_finite() || *r < 0.0) {
        return Err(serde::de::Error::custom("corner radii must be finite and nonnegative"));
    }
    Ok(radii)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct OptionChoice {
    value: String,
    label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum LayoutOption {
    Switch {
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        default: bool,
    },
    Choice {
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        default: String,
        choices: Vec<OptionChoice>,
    },
}

impl LayoutOption {
    fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Switch { label, .. } | Self::Choice { label, .. } if label.trim().is_empty() => Err("label must not be empty"),
            Self::Choice { default, choices, .. } => {
                if !(2..=6).contains(&choices.len()) {
                    return Err("a choice needs two to six values");
                }
                let mut values = BTreeSet::new();
                for choice in choices {
                    if choice.value.trim().is_empty() || choice.label.trim().is_empty() {
                        return Err("choice values and labels must not be empty");
                    }
                    if !values.insert(&choice.value) {
                        return Err("choice values must be unique");
                    }
                }
                if !values.contains(default) {
                    return Err("default must be one of the choice values");
                }
                Ok(())
            }
            Self::Switch { .. } => Ok(()),
        }
    }

    fn resolve(&self, saved: &Value) -> Value {
        match self {
            Self::Switch { default, .. } => Value::Bool(saved.as_bool().unwrap_or(*default)),
            Self::Choice { default, choices, .. } => {
                let value = saved.as_str().filter(|value| choices.iter().any(|choice| choice.value == *value));
                Value::String(value.unwrap_or(default).to_owned())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct LayoutOptionEntry {
    key: String,
    raw: Value,
    supported: Option<LayoutOption>,
    sets: option_sets::Sets,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayoutOptions(Vec<LayoutOptionEntry>);

impl Serialize for LayoutOptions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|entry| (&entry.key, &entry.raw)))
    }
}

fn read_options<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<LayoutOptions>, D::Error> {
    struct OptionsVisitor;

    impl<'de> serde::de::Visitor<'de> for OptionsVisitor {
        type Value = Option<LayoutOptions>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a map of layout options")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            use serde::de::Error;
            let mut options = Vec::new();
            let mut keys = BTreeSet::new();
            while let Some(key) = map.next_key::<String>()? {
                let mut bytes = key.bytes();
                if !bytes.next().is_some_and(|b| b.is_ascii_lowercase() || b == b'_') || !bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
                    return Err(M::Error::custom(format!("option key {key:?} must match ^[a-z_][a-z0-9_]*$")));
                }
                if key == "__proto__" {
                    return Err(M::Error::custom("option key __proto__ is reserved"));
                }
                if !keys.insert(key.clone()) {
                    return Err(M::Error::custom(format!("duplicate option {key:?}")));
                }
                let raw = map.next_value::<Value>()?;
                let kind = raw.get("kind").and_then(Value::as_str).ok_or_else(|| M::Error::custom(format!("option {key:?}: kind must be a string")))?;
                let supported = if matches!(kind, "switch" | "choice") {
                    let option = serde_json::from_value::<LayoutOption>(raw.clone()).map_err(|error| M::Error::custom(format!("option {key:?}: {error}")))?;
                    option.validate().map_err(|error| M::Error::custom(format!("option {key:?}: {error}")))?;
                    Some(option)
                } else {
                    None
                };
                let sets = match (raw.get("set"), &supported) {
                    (Some(set), Some(option)) => option_sets::Sets::read(set, option).map_err(|error| M::Error::custom(format!("option {key:?}: {error}")))?,
                    _ => option_sets::Sets::default(),
                };
                options.push(LayoutOptionEntry { key, raw, supported, sets });
            }
            Ok(Some(LayoutOptions(options)))
        }
    }

    deserializer.deserialize_map(OptionsVisitor)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Node {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloned_from: Option<ClonedFrom>,
    #[serde(default, deserialize_with = "read_options", skip_serializing_if = "Option::is_none")]
    pub(crate) options: Option<LayoutOptions>,
    #[serde(flatten)]
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    /// A block whose mod reports itself empty (`setSectionEmpty`) goes away whole, header
    /// and body, until the mod reports something to show.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_when_empty: bool,
    /// Folded to its header (a sidebar section): its size and `min` don't apply.
    #[serde(default, skip_serializing_if = "is_false")]
    pub collapsed: bool,
    /// A sidebar section's height follows its rows, up to a share of the sections column, then
    /// scrolls inside; `size` waits until this is off (`layout.auto`, a drag on its divider).
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto: bool,
    /// A name for people: tab captions use it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<Line>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corners: Option<Corners>,
    /// `sm`, `md` or `lg`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub padding: Option<Padding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<FocusLook>,
    /// Theme, fonts, terminal look for everything inside (cascading).
    #[serde(flatten)]
    pub look: Look,
    /// row/column: space between children.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<f32>,
    /// row/column: one line between children.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divider: Option<Divider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub movable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resizable: Option<bool>,
    /// Blocks floating over this node.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floating: Vec<Float>,
    /// Root only: `"system"` (default) or `"none"` (the layout draws its own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub titlebar: Option<Titlebar>,
    /// Root only, macOS with `"titlebar": "none"`: where the window buttons sit, px `[x, y]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traffic_lights: Option<[f32; 2]>,
    /// Root only: a picture of the layout for the settings screen (svg or png,
    /// relative to the app's folder: `layouts/<name>.svg`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// Root only: the terminal right-click menu's mod (default: `menu`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_menu: Option<String>,
    /// Root only: mods that can handle a terminal link, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link_handlers: Vec<String>,
    /// Root only: the mod that shows notifications (default: `toast`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toast: Option<String>,
    /// Dragging this node moves the window; a double-click maximizes it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub window_drag: bool,
    /// Root only: blur what's behind the window where the system can, so
    /// colors with alpha show the desktop through frosted glass.
    #[serde(default, skip_serializing_if = "is_false")]
    pub window_blur: bool,
}

impl Serialize for Node {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Node::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let node = Node::deserialize(deserializer)?;
        if node.corners.is_some() && matches!(node.kind, Kind::Block { .. }) {
            return Err(serde::de::Error::custom("corners require a row, column or stack"));
        }
        if node.children().iter().any(|child| child.options.is_some()) {
            return Err(serde::de::Error::custom("options are only allowed on the root layout node"));
        }
        node.validate_option_sets().map_err(serde::de::Error::custom)?;
        Ok(node)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Row,
    Column,
}

/// A layout file's text as a [`Node`], with a note for each old word the file still uses, which the reader is to report.
/// The file is not rewritten: a layout in the app home was already rewritten on start, so this finds old words only in one
/// outside it (a plugin's). `label` names the file in the notes.
pub fn parse_file(label: &str, text: &str) -> Result<(Node, Vec<String>), String> {
    let mut value: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let notes = crate::renames::migrate_layout_in_memory(&mut value).into_iter().map(|note| format!("{label}: {note}")).collect();
    match serde_json::from_value::<Node>(value) {
        Ok(node) => Ok((node, notes)),
        // A parse of the text names the line and column; a parse of the value does not.
        Err(error) => Err(serde_json::from_str::<Node>(text).err().unwrap_or(error).to_string()),
    }
}

impl Node {
    pub fn new(id: impl Into<String>, kind: Kind) -> Node {
        Node {
            id: id.into(),
            cloned_from: None,
            options: None,
            kind,
            size: None,
            min: None,
            max: None,
            hidden: false,
            hide_when_empty: false,
            collapsed: false,
            auto: false,
            title: None,
            background: None,
            border: None,
            radius: None,
            corners: None,
            shadow: None,
            padding: None,
            focus: None,
            look: Look::default(),
            gap: None,
            divider: None,
            movable: None,
            closable: None,
            resizable: None,
            floating: Vec::new(),
            titlebar: None,
            traffic_lights: None,
            preview: None,
            terminal_menu: None,
            link_handlers: Vec::new(),
            toast: None,
            window_drag: false,
            window_blur: false,
        }
    }

    pub fn block(id: impl Into<String>, content: Content) -> Node {
        Node::new(id, Kind::Block { content })
    }

    pub fn container(id: impl Into<String>, axis: Axis, children: Vec<Node>) -> Node {
        Node::new(
            id,
            match axis {
                Axis::Row => Kind::Row { children },
                Axis::Column => Kind::Column { children },
            },
        )
    }

    fn validate_option_sets(&self) -> Result<(), String> {
        for entry in self.option_entries() {
            entry.sets.validate(self).map_err(|error| format!("option {:?}: {error}", entry.key))?;
        }
        Ok(())
    }

    pub fn resolve_options(&self, saved: &Value) -> Value {
        Value::Object(
            self.option_entries()
                .filter_map(|entry| {
                    let option = entry.supported.as_ref()?;
                    Some((entry.key.clone(), option.resolve(&saved[&entry.key])))
                })
                .collect(),
        )
    }

    fn option_entries(&self) -> impl Iterator<Item = &LayoutOptionEntry> {
        self.options.iter().flat_map(|options| &options.0)
    }

    pub fn skipped_options(&self) -> impl Iterator<Item = String> {
        self.option_entries().filter(|entry| entry.supported.is_none()).map(|entry| format!("option {:?} skipped: unknown kind {}", entry.key, entry.raw["kind"]))
    }

    pub fn children(&self) -> &[Node] {
        match &self.kind {
            Kind::Row { children } | Kind::Column { children } | Kind::Stack { children, .. } => children,
            Kind::Block { .. } => &[],
        }
    }

    pub fn children_mut(&mut self) -> Option<&mut Vec<Node>> {
        match &mut self.kind {
            Kind::Row { children } | Kind::Column { children } | Kind::Stack { children, .. } => Some(children),
            Kind::Block { .. } => None,
        }
    }

    pub fn axis(&self) -> Option<Axis> {
        match self.kind {
            Kind::Row { .. } => Some(Axis::Row),
            Kind::Column { .. } => Some(Axis::Column),
            _ => None,
        }
    }

    pub fn content(&self) -> Option<&Content> {
        match &self.kind {
            Kind::Block { content } => Some(content),
            _ => None,
        }
    }

    /// The props of a view pane, to change what it shows (the workspace editor moves from create to edit).
    pub fn view_props_mut(&mut self) -> Option<&mut Value> {
        match &mut self.kind {
            Kind::Block { content: Content::View { props, .. } } => Some(props),
            _ => None,
        }
    }

    /// Puts other content in a block, keeping its id, so a pane changes what it shows in place.
    pub fn set_content(&mut self, new: Content) -> bool {
        match &mut self.kind {
            Kind::Block { content } => {
                *content = new;
                true
            }
            _ => false,
        }
    }

    pub fn terminal(&self) -> Option<&str> {
        match self.content() {
            Some(Content::Terminal { terminal }) => Some(terminal),
            _ => None,
        }
    }

    /// A pane in a tab: a terminal, or a mod or view beside them (a viewer, a board, tasks).
    pub fn is_pane(&self) -> bool {
        matches!(self.content(), Some(Content::Terminal { .. } | Content::Mod { .. } | Content::View { .. }))
    }

    pub fn closable(&self) -> bool {
        self.closable.unwrap_or(true)
    }

    pub fn resizable(&self) -> bool {
        self.resizable.unwrap_or(true)
    }

    /// Gives every node without an id one, using `fresh`.
    pub fn fill_ids(&mut self, fresh: &mut impl FnMut() -> String) {
        if self.id.is_empty() {
            self.id = fresh();
        }
        if let Some(c) = self.children_mut() {
            for n in c {
                n.fill_ids(fresh);
            }
        }
    }

    /// Every node, depth first (self included).
    pub fn walk(&self) -> Vec<&Node> {
        let mut out = vec![self];
        for c in self.children() {
            out.extend(c.walk());
        }
        out
    }

    pub fn find(&self, id: &str) -> Option<&Node> {
        if self.id == id {
            return Some(self);
        }
        self.children().iter().find_map(|c| c.find(id))
    }

    pub fn find_mut(&mut self, id: &str) -> Option<&mut Node> {
        if self.id == id {
            return Some(self);
        }
        self.children_mut()?.iter_mut().find_map(|c| c.find_mut(id))
    }

    pub fn find_float_mut(&mut self, id: &str) -> Option<&mut Float> {
        if let Some(i) = self.floating.iter().position(|f| f.id == id) {
            return self.floating.get_mut(i);
        }
        self.children_mut()?.iter_mut().find_map(|c| c.find_float_mut(id))
    }

    /// The ids from the root down to `id` (inclusive).
    pub fn path_to(&self, id: &str) -> Option<Vec<String>> {
        if self.id == id {
            return Some(vec![self.id.clone()]);
        }
        self.children().iter().find_map(|c| c.path_to(id)).map(|mut p| {
            p.insert(0, self.id.clone());
            p
        })
    }

    pub fn parent_of(&self, id: &str) -> Option<&Node> {
        let p = self.path_to(id)?;
        (p.len() >= 2).then(|| self.find(&p[p.len() - 2])).flatten()
    }

    /// Terminal blocks in tree order.
    pub fn terminals(&self) -> Vec<&Node> {
        self.walk().into_iter().filter(|n| n.terminal().is_some()).collect()
    }

    /// Pane blocks in tree order.
    pub fn panes(&self) -> Vec<&Node> {
        self.walk().into_iter().filter(|n| n.is_pane()).collect()
    }

    /// Visible blocks (hidden nodes and inactive stack children skipped).
    pub fn visible_blocks(&self) -> Vec<&Node> {
        if self.hidden {
            return vec![];
        }
        match &self.kind {
            Kind::Block { .. } => vec![self],
            Kind::Stack { children, active, .. } => match active_child(children, active.as_deref()) {
                Some(c) => c.visible_blocks(),
                None => vec![],
            },
            Kind::Row { children } | Kind::Column { children } => children.iter().flat_map(|c| c.visible_blocks()).collect(),
        }
    }

    /// Removes the node `id`. A row/column left with one child is replaced by
    /// that child (which takes its slot's size); stacks are kept even empty.
    pub fn remove(&mut self, id: &str) -> Option<Node> {
        let removed = remove_inner(self, id)?;
        collapse(self);
        Some(removed)
    }

    /// Takes the panes of a view out, each giving its room to its neighbor as a closed one does. False: nothing is left.
    pub fn take_out_view(&mut self, kind: &str) -> bool {
        let is_gone = |content: &Content| matches!(content, Content::View { view, .. } if view == kind);
        let gone: Vec<String> = self.walk().into_iter().filter(|n| n.content().is_some_and(is_gone)).map(|n| n.id.clone()).collect();
        for id in gone {
            if self.id == id {
                return false;
            }
            self.remove(&id);
        }
        !self.panes().is_empty()
    }

    /// Removes a composition slot without simplifying the authored layout.
    pub fn remove_slot(&mut self, id: &str) -> Option<Node> {
        let removed = remove_inner(self, id)?;
        if let Some(options) = &mut self.options {
            for node in removed.walk() {
                for entry in &mut options.0 {
                    entry.sets.remove_target(&node.id, &mut entry.raw);
                }
            }
        }
        Some(removed)
    }

    /// Puts `new` beside `target` along `axis` (after it). Reuses the parent
    /// if it already runs along that axis, else wraps the target.
    pub fn split(&mut self, target: &str, axis: Axis, new: Node, container_id: String) -> bool {
        if let Some(parent) = self.parent_of(target).map(|p| p.id.clone())
            && let Some(p) = self.find_mut(&parent)
            && p.axis() == Some(axis)
        {
            let c = p.children_mut().unwrap();
            let i = c.iter().position(|n| n.id == target).unwrap();
            // The new pane takes half of the target's share.
            let share = match c[i].size {
                Some(Size::Weight { weight }) => weight,
                None => 1.0,
                Some(Size::Px { .. }) => 1.0,
            };
            if !matches!(c[i].size, Some(Size::Px { .. })) {
                c[i].size = Some(Size::Weight { weight: share / 2.0 });
            }
            let mut new = new;
            new.size = Some(Size::Weight { weight: share / 2.0 });
            c.insert(i + 1, new);
            return true;
        }
        let Some(t) = self.find_mut(target) else { return false };
        let old = std::mem::replace(t, Node::new(container_id, Kind::Row { children: vec![] }));
        let mut old = old;
        let slot_size = old.size.take();
        let mut wrapper = Node::container(t.id.clone(), axis, vec![old, new]);
        wrapper.size = slot_size;
        *t = wrapper;
        true
    }

    /// Makes `child` the visible child of `stack`.
    pub fn select(&mut self, stack: &str, child: &str) -> bool {
        if let Some(s) = self.find_mut(stack)
            && let Kind::Stack { children, active, .. } = &mut s.kind
            && children.iter().any(|c| c.id == child)
        {
            *active = Some(child.to_owned());
            return true;
        }
        false
    }

    /// The tree with each slot block turned into a row of the mods that fill it
    /// (`fill(slot)`, in order), spaced by the slot's rule (`SlotEnds::of`) and as
    /// wide as they are together. Where the slot's room is known (it sits in a
    /// column of fixed width, a sidebar), the mods that do not fit drop from the
    /// end, whole. None when the tree has no slot.
    pub fn expand_slots(&self, fill: &dyn Fn(&str) -> Vec<SlotMod>) -> Option<Node> {
        fn fixed_width(n: &Node) -> f32 {
            match n.size {
                Some(Size::Px { px }) => px,
                _ => n.min.unwrap_or(0.0),
            }
        }
        // `room`: the width this node may take, when its ancestors fix it.
        fn visit(node: &mut Node, room: Option<f32>, fill: &dyn Fn(&str) -> Vec<SlotMod>, changed: &mut bool) {
            if let Some(Content::Slot { slot }) = node.content() {
                let slot = slot.clone();
                expand_slot(node, &slot, fill(&slot), room);
                *changed = true;
                return;
            }
            let row = matches!(node.kind, Kind::Row { .. });
            let Some(children) = node.children_mut() else { return };
            let fixed: f32 = children.iter().filter(|c| !c.hidden && !matches!(c.content(), Some(Content::Slot { .. }))).map(fixed_width).sum();
            for child in children {
                let is_slot = matches!(child.content(), Some(Content::Slot { .. }));
                let child_room = match (row, child.size) {
                    // A row this narrow is a sidebar folded to its rail: its slots show nothing.
                    (true, _) if is_slot => room.map(|w| if w < RAIL { 0.0 } else { (w - fixed).max(0.0) }),
                    (true, Some(Size::Px { px })) => Some(px),
                    (true, _) => None,
                    (false, _) => room,
                };
                visit(child, child_room, fill, changed);
            }
        }
        let mut tree = self.clone();
        let mut changed = false;
        visit(&mut tree, None, fill, &mut changed);
        changed.then_some(tree)
    }

    /// This tree as shown with disabled features (features.rs): their mods'
    /// blocks and floats and their nodes hidden, and containers they left with
    /// nothing to show hidden too. None when nothing is hidden.
    pub fn hide_features(&self, mod_off: &dyn Fn(&str) -> bool, node_off: &dyn Fn(&str) -> bool) -> Option<Node> {
        fn mod_name(content: &Content) -> Option<&str> {
            match content {
                Content::Mod { name, .. } => Some(name),
                _ => None,
            }
        }
        // Returns whether this node is hidden because of a feature.
        fn visit(node: &mut Node, mod_off: &dyn Fn(&str) -> bool, node_off: &dyn Fn(&str) -> bool, changed: &mut bool) -> bool {
            for float in node.floating.iter_mut().filter(|f| !f.hidden) {
                if mod_name(&float.content).is_some_and(mod_off) {
                    float.hidden = true;
                    *changed = true;
                }
            }
            if node.hidden {
                return false;
            }
            let off = node_off(&node.id)
                || node.content().and_then(mod_name).is_some_and(mod_off)
                || node.children_mut().is_some_and(|children| {
                    let mut any = false;
                    for child in children.iter_mut() {
                        any |= visit(child, mod_off, node_off, changed);
                    }
                    any && children.iter().all(|c| c.hidden)
                });
            if off {
                node.hidden = true;
                *changed = true;
            }
            off
        }
        let mut tree = self.clone();
        let mut changed = false;
        visit(&mut tree, mod_off, node_off, &mut changed);
        // The window always draws its root, even with nothing in it.
        tree.hidden = self.hidden;
        changed.then_some(tree)
    }

    pub fn active_child(&self) -> Option<&Node> {
        match &self.kind {
            Kind::Stack { children, active, .. } => active_child(children, active.as_deref()),
            _ => None,
        }
    }

    /// Swaps two nodes' places in the tree (sizes stay with the places).
    pub fn swap(&mut self, a: &str, b: &str) -> bool {
        let (Some(na), Some(nb)) = (self.find(a).cloned(), self.find(b).cloned()) else { return false };
        if na.walk().iter().any(|n| n.id == b) || nb.walk().iter().any(|n| n.id == a) {
            return false;
        }
        let (sa, sb) = (na.size, nb.size);
        if let Some(x) = self.find_mut(a) {
            *x = Node { size: sa, ..nb.clone() };
            x.id = format!("\u{0}swap-{b}");
        }
        if let Some(y) = self.find_mut(b) {
            *y = Node { size: sb, ..na };
        }
        if let Some(x) = self.find_mut(&format!("\u{0}swap-{b}")) {
            x.id = b.to_owned();
        }
        true
    }
}

fn active_child<'a>(children: &'a [Node], active: Option<&str>) -> Option<&'a Node> {
    let visible = || children.iter().filter(|c| !c.hidden);
    active.and_then(|a| visible().find(|c| c.id == a)).or_else(|| visible().next())
}

fn remove_inner(node: &mut Node, id: &str) -> Option<Node> {
    let c = node.children_mut()?;
    if let Some(i) = c.iter().position(|n| n.id == id) {
        let removed = c.remove(i);
        // Its share goes back to the neighbor it was split from (the one
        // before it, else the next), not spread over everyone.
        if matches!(node.kind, Kind::Row { .. } | Kind::Column { .. }) {
            let weight = |s: Option<Size>| match s {
                Some(Size::Weight { weight }) => Some(weight),
                None => Some(1.0),
                Some(Size::Px { .. }) => None,
            };
            let c = node.children_mut().unwrap();
            if let Some(gone) = weight(removed.size)
                && let Some(n) = c.get_mut(i.saturating_sub(1))
                && let Some(w) = weight(n.size)
            {
                n.size = Some(Size::Weight { weight: w + gone });
            }
        }
        if let Kind::Stack { children, active, .. } = &mut node.kind
            && active.as_deref() == Some(id)
        {
            // The neighbor that slides into its place (or the last one) becomes active.
            *active = children.get(i).or(children.last()).map(|n| n.id.clone());
        }
        return Some(removed);
    }
    c.iter_mut().find_map(|n| remove_inner(n, id))
}

fn collapse(node: &mut Node) {
    // A stack's children are tabs: they keep their identity even with one
    // pane or none (the owner decides when a tab closes).
    let in_stack = matches!(node.kind, Kind::Stack { .. });
    if let Some(c) = node.children_mut() {
        for n in c.iter_mut() {
            collapse(n);
        }
        if in_stack {
            return;
        }
        // Rows/columns emptied by removals vanish; ones left with one child give way to it.
        c.retain(|n| !(matches!(n.kind, Kind::Row { .. } | Kind::Column { .. }) && n.children().is_empty()));
        for n in c.iter_mut() {
            if matches!(n.kind, Kind::Row { .. } | Kind::Column { .. }) && n.children().len() == 1 {
                let size = n.size;
                let mut only = n.children_mut().unwrap().remove(0);
                only.size = size;
                *n = only;
            }
        }
    }
}

/// Where a floating block dropped with its center at `(x, y)` (relative to its
/// node, `w` × `h`) settles: the nearest edge, and the third along it.
pub fn snap(x: f32, y: f32, w: f32, h: f32) -> (Edge, Align) {
    let (x, y) = (x.clamp(0.0, w), y.clamp(0.0, h));
    // Distances as shares of the node, so wide windows don't favor top and bottom.
    let (fx, fy) = (x / w.max(1.0), y / h.max(1.0));
    let edge = [(Edge::Left, fx), (Edge::Right, 1.0 - fx), (Edge::Top, fy), (Edge::Bottom, 1.0 - fy)].into_iter().min_by(|a, b| a.1.total_cmp(&b.1)).map(|(e, _)| e).unwrap_or_default();
    let along = if edge.vertical() { fy } else { fx };
    let align = if along < 1.0 / 3.0 {
        Align::Start
    } else if along > 2.0 / 3.0 {
        Align::End
    } else {
        Align::Center
    };
    (edge, align)
}

#[cfg(test)]
mod tests {
    fn spaced(name: &str, width: f32) -> SlotMod {
        SlotMod { name: name.into(), width, cell: false }
    }

    fn cell(name: &str, width: f32) -> SlotMod {
        SlotMod { name: name.into(), width, cell: true }
    }

    /// Each child of an expanded slot: its id and width, and the mod it shows (None: room).
    fn slot_row(tree: &Node, id: &str) -> Vec<(String, f32, Option<String>)> {
        let slot = tree.find(id).unwrap();
        slot.children()
            .iter()
            .map(|c| {
                let Some(Size::Px { px }) = c.size else { panic!("{} has no px width", c.id) };
                let name = match c.content() {
                    Some(Content::Mod { name, props }) => {
                        assert!(props["slot"].is_string(), "a slot mod's props name its slot");
                        Some(name.clone())
                    }
                    _ => None,
                };
                (c.id.clone(), px, name)
            })
            .collect()
    }

    fn bar_tree() -> Node {
        serde_json::from_value(serde_json::json!({
            "id": "top", "type": "row", "children": [
                { "id": "bar", "type": "block", "size": { "weight": 1 }, "content": { "mod": "page-bar" } },
                { "id": "status", "type": "block", "content": { "slot": "bar" } }
            ]
        }))
        .unwrap()
    }

    #[test]
    fn a_slot_becomes_a_row_of_the_mods_that_fill_it() {
        let tree = bar_tree();
        assert!(matches!(tree.find("status").unwrap().content(), Some(Content::Slot { slot }) if slot == "bar"));
        let filled = tree.expand_slots(&|slot| if slot == "bar" { vec![spaced("approvals", 28.0), spaced("usage", 60.0)] } else { vec![] }).unwrap();
        let status = filled.find("status").unwrap();
        assert!(!status.hidden);
        assert!(!status.resizable(), "no drag edge between the mods in a slot");
        assert_eq!(filled.find("status-approvals").unwrap().content(), Some(&Content::Mod { name: "approvals".into(), props: serde_json::json!({"slot": "bar"}) }));
        // One gap before each mod, the page bar's machine picker included, and the bar's end after the last.
        assert_eq!(
            slot_row(&filled, "status"),
            [
                ("status-gap-0".to_owned(), 4.0, None),
                ("status-approvals".to_owned(), 28.0, Some("approvals".to_owned())),
                ("status-gap-1".to_owned(), 4.0, None),
                ("status-usage".to_owned(), 60.0, Some("usage".to_owned())),
                ("status-end".to_owned(), 8.0, None),
            ]
        );
        assert_eq!(status.size, Some(Size::Px { px: 104.0 }));
        assert!(filled.find("bar").is_some() && tree.find("bar").unwrap().expand_slots(&|_| vec![]).is_none(), "no slot, no copy");
    }

    /// A mod.json with only `slot_size` pads itself inside its cell, as before `slot_width`: it gets the 8 px the page
    /// bar used to end with, nothing between it and its neighbours, and no end after it, so it sits where it did.
    #[test]
    fn a_slot_size_mod_keeps_the_room_it_had_before_the_gap_rule() {
        let filled = bar_tree().expand_slots(&|_| vec![cell("approvals", 36.0), cell("docker", 40.0)]).unwrap();
        assert_eq!(
            slot_row(&filled, "status"),
            [("status-gap-0".to_owned(), 8.0, None), ("status-approvals".to_owned(), 36.0, Some("approvals".to_owned())), ("status-docker".to_owned(), 40.0, Some("docker".to_owned())),]
        );
        let mixed = bar_tree().expand_slots(&|_| vec![cell("approvals", 36.0), spaced("usage", 60.0)]).unwrap();
        let widths: Vec<f32> = slot_row(&mixed, "status").into_iter().map(|(_, px, _)| px).collect();
        assert_eq!(widths, [8.0, 36.0, 4.0, 60.0, 8.0], "a spaced mod after it still gets the gap and the end");
    }

    /// The page bar leaves its end to the slot, so an empty bar slot keeps the end and the bar's last button stays put.
    #[test]
    fn an_empty_bar_slot_keeps_the_bars_end_and_other_empty_slots_hide() {
        let empty = bar_tree().expand_slots(&|_| vec![]).unwrap();
        let status = empty.find("status").unwrap();
        assert!(!status.hidden);
        assert_eq!(status.size, Some(Size::Px { px: 8.0 }));
        assert_eq!(slot_row(&empty, "status"), [("status-end".to_owned(), 8.0, None)]);
        let footer = sidebar(268.0).expand_slots(&|_| vec![]).unwrap();
        assert!(footer.find("footer-slot").unwrap().hidden, "nothing new shows in the footer unless a mod asks");
    }

    fn sidebar(width: f32) -> Node {
        serde_json::from_value(serde_json::json!({
            "id": "page", "type": "row", "children": [
                { "id": "sidebar", "type": "column", "size": { "px": width }, "children": [
                    { "id": "lists", "type": "block", "size": { "weight": 1 }, "content": { "terminal": "none" } },
                    { "id": "footer", "type": "column", "size": { "px": 32 }, "children": [
                        { "id": "footer-row", "type": "row", "children": [
                            { "id": "footer-slot", "type": "block", "content": { "slot": "footer" } },
                            { "id": "foot", "type": "block", "size": { "weight": 1 }, "min": 44, "content": { "mod": "sidebar" } }
                        ]}
                    ]}
                ]},
                { "id": "work", "type": "block", "size": { "weight": 1 }, "content": { "terminal": "none" } }
            ]
        }))
        .unwrap()
    }

    /// The footer starts its mods at its left end, one gap apart, and leaves the right to the settings button.
    #[test]
    fn a_footer_slot_spaces_its_mods_from_the_sidebars_left_end() {
        let filled = sidebar(268.0).expand_slots(&|slot| if slot == "footer" { vec![spaced("usage", 64.0), spaced("approvals", 28.0)] } else { vec![] }).unwrap();
        let widths: Vec<(f32, Option<String>)> = slot_row(&filled, "footer-slot").into_iter().map(|(_, px, name)| (px, name)).collect();
        assert_eq!(widths, [(8.0, None), (64.0, Some("usage".into())), (4.0, None), (28.0, Some("approvals".into()))]);
        assert_eq!(filled.find("footer-slot").unwrap().size, Some(Size::Px { px: 104.0 }));
    }

    /// The footer's room is the sidebar's width less the settings button's (its block's `min`). Mods that do not fit
    /// drop from the end, whole, never cut in half; a wider sidebar shows them again.
    #[test]
    fn footer_mods_that_do_not_fit_drop_whole_from_the_end() {
        let five = || (0..5).map(|i| spaced(&format!("m{i}"), 40.0)).collect::<Vec<_>>();
        let shown = |width: f32| -> Vec<String> {
            let filled = sidebar(width).expand_slots(&|_| five()).unwrap();
            slot_row(&filled, "footer-slot").into_iter().filter_map(|(_, _, name)| name).collect()
        };
        // The room is the width less 44: 8 + 40 for the first mod, then 4 + 40 a mod. Five need exactly 224.
        assert_eq!(shown(268.0).len(), 5);
        assert_eq!(shown(240.0), ["m0", "m1", "m2", "m3"]);
        assert_eq!(shown(200.0), ["m0", "m1", "m2"]);
        let slot = sidebar(240.0).expand_slots(&|_| five()).unwrap();
        let Some(Size::Px { px }) = slot.find("footer-slot").unwrap().size else { panic!() };
        assert!(px + 44.0 <= 240.0, "the settings button keeps its room: {px}");
    }

    /// A sidebar folded to its rail (44 px, 76 on macOS) is the settings button alone: its footer slot shows nothing.
    #[test]
    fn a_sidebar_folded_to_its_rail_shows_no_footer_mods() {
        for rail in [44.0, 76.0, 159.0] {
            let filled = sidebar(rail).expand_slots(&|_| vec![spaced("dot", 8.0)]).unwrap();
            assert!(filled.find("footer-slot").unwrap().hidden, "rail {rail}");
        }
        assert!(!sidebar(160.0).expand_slots(&|_| vec![spaced("dot", 8.0)]).unwrap().find("footer-slot").unwrap().hidden);
    }

    /// Every shipped layout with a sidebar footer gives mods its slot, and the hairline spans the slot and the button.
    #[test]
    fn shipped_sidebar_footers_have_the_footer_slot() {
        for (name, text) in [("code", include_str!("../defaults/layouts/code.json")), ("main", include_str!("../defaults/layouts/main.json"))] {
            let tree: Node = serde_json::from_str(text).unwrap();
            let footer = tree.find("sidebar-footer").unwrap_or_else(|| panic!("{name}: no sidebar-footer"));
            let slot = footer.walk().into_iter().find(|n| matches!(n.content(), Some(Content::Slot { slot }) if slot == "footer"));
            assert!(slot.is_some(), "{name}: the sidebar footer has no footer slot");
            assert!(tree.find("sidebar-footer-rule").is_some_and(|rule| rule.background.is_some()), "{name}: the footer's hairline");
            let filled = tree.expand_slots(&|slot| if slot == "footer" { vec![spaced("usage", 64.0)] } else { vec![] }).unwrap();
            assert!(filled.find("sidebar-footer-slot-usage").is_some(), "{name}: the mod shows in a wide sidebar");
        }
    }

    use super::*;

    #[test]
    fn disabled_features_hide_their_blocks_and_the_containers_they_empty() {
        let mut main: Node = serde_json::from_str(include_str!("../defaults/layouts/main.json")).unwrap();
        // The panel as the person opened it.
        main.find_mut("panel").unwrap().hidden = false;
        assert!(main.hide_features(&|_| false, &|_| false).is_none(), "nothing off: no copy");
        let sessions_off = |m: &str| matches!(m, "files" | "changes");
        let shown = main.hide_features(&sessions_off, &|_| false).unwrap();
        for id in ["files", "changes", "panel-body", "panel"] {
            assert!(shown.find(id).unwrap().hidden, "{id} should be hidden");
        }
        for id in ["sheet", "main", "sidebar", "agents", "tabs"] {
            assert!(!shown.find(id).unwrap().hidden, "{id} should stay");
        }
        let without_agents = main.hide_features(&|_| false, &|id| id == "agents").unwrap();
        assert!(without_agents.find("agents").unwrap().hidden);
        assert!(!without_agents.find("sidebar-lists").unwrap().hidden, "spaces still shows");
        assert!(!main.find("files").unwrap().hidden, "the authored tree is untouched");
        let all_off = main.hide_features(&|_| true, &|_| false).unwrap();
        assert!(!all_off.hidden, "the root stays");
    }

    #[test]
    fn layout_options_resolve_only_matching_values() {
        let source = serde_json::json!({
            "type": "row", "children": [],
            "options": {
                "compact": {"kind":"switch", "label":"Compact labels", "default":false},
                "detail": {"kind":"choice", "label":"Details", "default":"short", "choices":[
                    {"value":"short","label":"Short"}, {"value":"full","label":"Full"}
                ]}
            }
        });
        let node: Node = serde_json::from_value(source.clone()).unwrap();
        assert_eq!(serde_json::to_value(&node).unwrap()["options"], source["options"]);
        assert_eq!(node.resolve_options(&serde_json::json!({"compact": true, "detail": "full", "unused": false})), serde_json::json!({"compact": true, "detail": "full"}));
        assert_eq!(node.resolve_options(&serde_json::json!({"compact": "true", "detail": "retired"})), serde_json::json!({"compact": false, "detail": "short"}));
        assert_eq!(Node::container("empty", Axis::Row, vec![]).resolve_options(&Value::Null), serde_json::json!({}));
    }

    #[test]
    fn known_options_keep_file_order_and_tolerate_new_fields() {
        let source = r#"{"type":"row","children":[],"options":{
            "zebra":{"kind":"switch","label":"Zebra","default":true,"future_field":42},
            "later":{"kind":"slider","whatever":true},
            "_two2":{"kind":"choice","label":"Two","default":"a","choices":[
                {"value":"a","label":"A","future_field":4},{"value":"b","label":"B"}
            ]}
        }}"#;
        let node: Node = serde_json::from_str(source).unwrap();
        assert_eq!(node.skipped_options().collect::<Vec<_>>(), [r#"option "later" skipped: unknown kind "slider""#]);
        assert_eq!(node.resolve_options(&Value::Null), serde_json::json!({"zebra":true, "_two2":"a"}));
        let raw = serde_json::to_value(&node).unwrap();
        let authored = raw["options"].as_object().unwrap().keys().map(String::as_str).collect::<Vec<_>>();
        assert_eq!(authored, ["zebra", "later", "_two2"]);
        assert_eq!(raw["options"]["zebra"]["future_field"], 42);
    }

    #[test]
    fn invalid_layout_options_reject_the_layout() {
        use serde_json::json;

        let switch = json!({"kind":"switch", "label":"Compact labels", "default":false});
        let choice = json!({"kind":"choice", "label":"Details", "default":"full", "choices":[
            {"value":"short","label":"Short"}, {"value":"full","label":"Full"}
        ]});
        for (field, value) in [
            ("kind", json!(false)),
            ("label", json!(" ")),
            ("default", json!(false)),
            ("default", json!("retired")),
            ("choices", json!([])),
            ("choices", json!([{"value":"full","label":"Full"}, {"value":"full","label":"Duplicate"}])),
        ] {
            let mut invalid = choice.clone();
            invalid[field] = value;
            let root = json!({"type":"row", "children":[], "options":{"valid":switch,"invalid":invalid}});
            let error = serde_json::from_value::<Node>(root).unwrap_err();
            assert!(error.to_string().contains("invalid"), "{error}");
        }
        for key in ["", "2", "2fast", "Mixed", "with-dash", "white space", "é"] {
            let invalid = json!({"type":"row", "children":[], "options":{(key):switch}});
            let error = serde_json::from_value::<Node>(invalid).unwrap_err().to_string();
            assert!(error.contains("must match ^[a-z_][a-z0-9_]*$"), "{error}");
        }
        let reserved = json!({"type":"row", "children":[], "options":{"__proto__":switch}});
        assert!(serde_json::from_value::<Node>(reserved).unwrap_err().to_string().contains("reserved"));
        let row = json!({"type":"row", "children":[{"type":"row", "children":[], "options":{"nested": switch}}]});
        assert!(serde_json::from_value::<Node>(row).unwrap_err().to_string().contains("root"));
    }

    #[test]
    fn floats_snap_to_the_nearest_edge_and_third() {
        assert_eq!(snap(10.0, 400.0, 1200.0, 800.0), (Edge::Left, Align::Center));
        assert_eq!(snap(1190.0, 20.0, 1200.0, 800.0), (Edge::Right, Align::Start));
        assert_eq!(snap(600.0, 5.0, 1200.0, 800.0), (Edge::Top, Align::Center));
        assert_eq!(snap(1000.0, 790.0, 1200.0, 800.0), (Edge::Bottom, Align::End));
        assert_eq!(snap(-50.0, 900.0, 1200.0, 800.0).1, Align::End);
    }

    #[test]
    fn floats_round_trip() {
        let json = r#"{ "id": "root", "type": "block", "content": {"agent": "focused"},
          "floating": [ { "id": "team", "content": {"mod": "team"}, "edge": "left" } ] }"#;
        let n: Node = serde_json::from_str(json).unwrap();
        assert_eq!(n.content(), Some(&Content::Agent { agent: "focused".into() }));
        assert_eq!((n.floating[0].edge, n.floating[0].align), (Edge::Left, Align::Center));
        let back: Node = serde_json::from_str(&serde_json::to_string(&n).unwrap()).unwrap();
        assert_eq!(back, n);
    }

    fn term(id: &str) -> Node {
        Node::block(id, Content::Terminal { terminal: format!("t-{id}") })
    }

    #[test]
    fn nodes_carry_looks_backgrounds_padding_and_shadows() {
        let json = r##"{ "id": "root", "type": "column", "theme": "ink", "font": "Berkeley Mono", "font_size": 13, "font_weight": 300, "font_weight_bold": 600,
          "terminal_opacity": 0.85, "padding": [16, 12], "shadow": "lg",
          "background": { "gradient": ["#123a6e", "#2a6db3"], "angle": 160 },
          "children": [ { "id": "a", "type": "block", "content": { "mod": "x" }, "background": "surface", "padding": 8 },
                        { "id": "b", "type": "block", "content": { "mod": "y" }, "background": { "image": "bg/sky.jpg" } } ] }"##;
        let n: Node = serde_json::from_str(json).unwrap();
        assert_eq!((n.look.theme.as_ref().map(|t| t.pick(true)), n.look.font_size, n.look.terminal_opacity), (Some("ink"), Some(13.0), Some(0.85)));
        assert_eq!((n.look.font_weight, n.look.font_weight_bold), (Some(300), Some(600)));
        assert_eq!(n.padding.map(Padding::axes), Some((16.0, 12.0)));
        assert!(matches!(n.background, Some(Background::Gradient { angle, .. }) if angle == 160.0));
        assert_eq!(n.find("a").unwrap().background, Some(Background::Color("surface".into())));
        assert!(matches!(&n.find("b").unwrap().background, Some(Background::Image { fit: Fit::Cover, .. })));
        let back: Node = serde_json::from_str(&serde_json::to_string(&n).unwrap()).unwrap();
        assert_eq!(back, n);
    }

    #[test]
    fn layout_container_corners_round_trip() {
        let json = serde_json::json!({
            "id": "outer",
            "type": "row",
            "corners": { "radii": [11., 0., 5.25, 8.], "outside": "chrome" },
            "children": []
        });
        let node: Node = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(node).unwrap(), json);

        let mut invalid = json;
        invalid["corners"]["radii"][0] = serde_json::json!(-1);
        assert!(serde_json::from_value::<Node>(invalid).is_err());
        let block = serde_json::json!({
            "type": "block", "content": { "mod": "example" },
            "corners": { "radii": [11, 11, 11, 11], "outside": "chrome" }
        });
        let error = serde_json::from_value::<Node>(block).unwrap_err();
        assert!(error.to_string().contains("corners require a row, column or stack"));
        assert!(serde_json::to_value(Node::new("outer", Kind::Row { children: vec![] })).unwrap().get("corners").is_none());
    }

    #[test]
    fn tab_blocks_say_how_their_panes_are_framed() {
        let json = r#"{ "id": "main", "type": "block", "content": { "panes": "active",
          "pane": { "header": { "content": { "mod": "pane" }, "height": 28, "reveal": "hover", "position": "bottom" },
                    "radius": 10, "gap": 8, "lone": true, "border": { "width": 1, "color": "border" }, "veil": 0.4 } } }"#;
        let n: Node = serde_json::from_str(json).unwrap();
        let Some(Content::Panes { pane: Some(f), .. }) = n.content() else { panic!("no frame") };
        let h = f.header.as_ref().unwrap();
        assert!(h.hover() && h.bottom() && f.lone);
        assert_eq!((f.radius, f.gap, h.height), (Some(10.0), Some(8.0), Some(28.0)));
        assert_eq!(f.veil, Some(0.4));
        let back: Node = serde_json::from_str(&serde_json::to_string(&n).unwrap()).unwrap();
        assert_eq!(back, n);
    }

    #[test]
    fn layout_pane_corners_round_trip() {
        let source = serde_json::json!({
            "type": "block", "background": "chrome",
            "content": {"panes": "active", "pane": {
                "gap": 6.0, "corners": {"radii": [11., 8., 0., 4.25], "outside": "chrome"}
            }}
        });
        let layout: Node = serde_json::from_value(source.clone()).unwrap();
        let serialized = serde_json::to_value(&layout).unwrap();
        assert_eq!(serialized["content"]["pane"], source["content"]["pane"]);
        let mut invalid = source;
        invalid["content"]["pane"]["corners"]["radii"][1] = serde_json::json!(-1);
        assert!(serde_json::from_value::<Node>(invalid).is_err());
        assert!(serde_json::to_value(PaneFrame::default()).unwrap().get("corners").is_none());
    }

    #[test]
    fn documents_parse_with_types_sizes_and_looks() {
        let json = r#"{ "id": "root", "type": "row", "divider": {"width": 1, "color": "border"}, "window_blur": true,
          "children": [
            { "id": "sidebar", "type": "column", "size": {"px": 260},
              "children": [ { "id": "spaces", "type": "block", "content": {"mod": "spaces"} },
                            { "id": "agents", "type": "block", "content": {"mod": "agents"} } ] },
            { "id": "main", "type": "block", "content": {"panes": "active"} } ] }"#;
        let n: Node = serde_json::from_str(json).unwrap();
        assert_eq!(n.find("sidebar").unwrap().size, Some(Size::Px { px: 260.0 }));
        assert!(n.window_blur && !n.find("sidebar").unwrap().window_blur);
        assert_eq!(n.find("main").unwrap().content(), Some(&Content::Panes { panes: "active".into(), pane: None }));
        let back: Node = serde_json::from_str(&serde_json::to_string(&n).unwrap()).unwrap();
        assert_eq!(back, n);
    }

    #[test]
    fn dividers_light_up_in_the_drag_color_unless_given_their_own() {
        let plain: Divider = serde_json::from_str(r#"{"width": 1, "color": "border"}"#).unwrap();
        assert_eq!((plain.hover.as_deref(), plain.active.as_deref()), (None, None));
        assert_eq!(serde_json::to_value(&plain).unwrap(), serde_json::json!({"width": 1.0, "color": "border"}));
        assert_eq!(plain.color_for(false, false), "border");
        for (hovered, dragging) in [(true, false), (false, true), (true, true)] {
            assert_eq!(plain.color_for(hovered, dragging), crate::settings::DRAG);
        }
        let lit: Divider = serde_json::from_str(r##"{"color": "#00000000", "hover": "accent", "active": "#3b82f6"}"##).unwrap();
        assert_eq!(lit.width, 1.0);
        assert_eq!(lit.color_for(false, false), "#00000000");
        assert_eq!(lit.color_for(true, false), "accent");
        assert_eq!(lit.color_for(false, true), "#3b82f6");
        assert_eq!(lit.color_for(true, true), "#3b82f6");
        let hover_only = Divider { active: None, ..lit.clone() };
        assert_eq!(hover_only.color_for(false, true), "accent");
        let back: Divider = serde_json::from_str(&serde_json::to_string(&lit).unwrap()).unwrap();
        assert_eq!(back, lit);
    }

    #[test]
    fn splits_reuse_a_same_axis_parent_and_wrap_otherwise() {
        let mut n = Node::new("tab", Kind::Stack { children: vec![term("a")], active: None, header: None });
        assert!(n.split("a", Axis::Row, term("b"), "r1".into()));
        assert_eq!(n.find("r1").map(|r| r.children().len()), Some(2));
        assert!(n.split("b", Axis::Row, term("c"), "unused".into()));
        assert_eq!(n.find("r1").map(|r| r.children().len()), Some(3));
        assert!(n.split("c", Axis::Column, term("d"), "c1".into()));
        assert_eq!(n.find("c1").map(|c| c.children().iter().map(|x| x.id.clone()).collect::<Vec<_>>()), Some(vec!["c".into(), "d".into()]));
        assert_eq!(n.terminals().iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["a", "b", "c", "d"]);
    }

    #[test]
    fn closing_a_split_gives_its_share_back_to_the_pane_it_came_from() {
        let w = |n: &Node, id: &str| match n.find(id).and_then(|x| x.size) {
            Some(Size::Weight { weight }) => weight,
            _ => 1.0,
        };
        let mut a = term("a");
        a.size = Some(Size::Weight { weight: 0.7 });
        let mut b = term("b");
        b.size = Some(Size::Weight { weight: 0.3 });
        let mut n = Node::container("tab", Axis::Row, vec![a, b]);
        // b split the same way: c takes half of b's share; closing c gives it back.
        n.split("b", Axis::Row, term("c"), "unused".into());
        n.remove("c");
        assert_eq!((w(&n, "a"), w(&n, "b")), (0.7, 0.3));
        // Closing the first one hands its share to the next.
        n.split("a", Axis::Row, term("d"), "unused".into());
        n.remove("a");
        assert_eq!((w(&n, "d"), w(&n, "b")), (0.7, 0.3));
    }

    #[test]
    fn removing_collapses_single_children_but_keeps_stacks_and_the_root() {
        let tab = Node::new("t1", Kind::Row { children: vec![term("a"), term("b")] });
        let mut n = Node::new("tabs", Kind::Stack { children: vec![tab, term("solo")], active: Some("solo".into()), header: None });
        n.remove("b");
        // A stack's child keeps its identity even when one pane is left.
        assert_eq!(n.children()[0].id, "t1");
        assert_eq!(n.children()[0].children().len(), 1);
        n.remove("solo");
        assert_eq!(n.active_child().map(|c| c.id.as_str()), Some("t1"));
        // Inside it, a split left with one pane gives way to it.
        n.split("a", Axis::Column, term("c"), "c1".into());
        n.remove("c");
        assert_eq!(n.find("t1").unwrap().children()[0].id, "a");
        n.remove("t1");
        assert!(matches!(n.kind, Kind::Stack { ref children, .. } if children.is_empty()));
        // The root container itself never gives way (a tab's arrangement keeps its id).
        let mut root = Node::container("ctx", Axis::Row, vec![term("x"), term("y")]);
        root.remove("y");
        assert_eq!((root.id.as_str(), root.children().len()), ("ctx", 1));
    }

    #[test]
    fn removing_a_composition_slot_keeps_authored_containers() {
        let mut panel = Node::container("panel", Axis::Column, vec![term("panel-body")]);
        panel.hidden = true;
        panel.size = Some(Size::Px { px: 368.0 });
        let mut root = Node::container("work-body", Axis::Row, vec![term("coordinator"), term("main"), panel.clone()]);
        assert!(root.remove_slot("coordinator").is_some());
        assert!(root.find("coordinator").is_none());
        assert_eq!(root.find("panel"), Some(&panel));
        assert!(root.remove_slot("missing").is_none());
    }

    #[test]
    fn stacks_select_and_hidden_children_fall_back() {
        let mut n = Node::new("s", Kind::Stack { children: vec![term("a"), term("b")], active: None, header: None });
        assert!(n.select("s", "b"));
        assert_eq!(n.visible_blocks().iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["b"]);
        n.find_mut("b").unwrap().hidden = true;
        assert_eq!(n.active_child().map(|c| c.id.as_str()), Some("a"));
    }

    #[test]
    fn swapping_keeps_sizes_with_places() {
        let mut n = Node::container("r", Axis::Row, vec![term("a"), term("b"), term("c")]);
        n.find_mut("a").unwrap().size = Some(Size::Px { px: 100.0 });
        assert!(n.swap("a", "c"));
        let ids: Vec<_> = n.children().iter().map(|c| c.id.clone()).collect();
        assert_eq!(ids, ["c", "b", "a"]);
        assert_eq!(n.children()[0].size, Some(Size::Px { px: 100.0 }));
    }
}
