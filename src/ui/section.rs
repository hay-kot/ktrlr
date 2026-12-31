//! The columns of the sidebar. Every section, native or a mod's (through `shell().section`), draws in these and keeps no inset
//! of its own, so titles, labels, rows and marks line up from one section to the next (Hayden, t-0lrz0fvx: "the whole thing
//! feels randomly applied").

use super::sidebar_icons::{ROW_BUTTON, ROW_ICON};
use super::tokens;
use super::tree::{ROW_HEIGHT, SESSIONS, STEP};
use crate::settings::{color as c, z};
use gpui::*;
use serde_json::{Value, json};

/// A header's title, a machine's or group's label and an empty section's hint start here, and every mark at a row's right end
/// stops this far from the other side.
pub const EDGE: f32 = 16.0;
/// A first-level row starts here: its icon, or its name when it has none. Each level below adds `tree::STEP`.
pub const ROW: f32 = 26.0;
/// The space above a row.
pub const ROW_GAP: f32 = 4.0;
/// The space between a row's parts, its icon and its name among them.
pub const PART_GAP: f32 = 8.0;
/// A row that hangs from a connector (a terminal, an agent's helper).
pub const LEAF: f32 = 28.0;
/// A machine's or group's label row.
pub const LABEL: f32 = 26.0;
/// The space above a label that follows rows, in place of `ROW_GAP` (Hayden, t-5wkczafk).
pub const LABEL_GAP: f32 = 14.0;
/// How many rows a list that scrolls keeps in view at its smallest. A shorter list shows whole.
pub const FEW_ROWS: usize = 3;
/// Where a row's hover buttons end, so the last one's icon stops at `EDGE`.
pub const BUTTONS_END: f32 = EDGE - (ROW_BUTTON - ROW_ICON) / 2.0;

/// What a label stands over. Each kind has one look in every section, with no count, colour or tile (Hayden, t-8bishrsw).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Label {
    Machine,
    /// A repo, workspace, tag, agent status or host.
    Group,
}

/// The box of a label. `spaced`: it follows rows, so it stands apart from them.
pub fn label_row<E: Styled>(el: E, spaced: bool) -> E {
    el.relative().flex().flex_none().items_center().gap(z(PART_GAP)).h(z(LABEL)).mt(z(if spaced { LABEL_GAP } else { ROW_GAP })).px(z(EDGE)).text_size(z(tokens::text::DETAIL))
}

/// How far down the third row (`FEW_ROWS`) of a list ends, or the whole of a shorter one. Each row says whether it is a label,
/// which takes room and is no row, and how far it advances the list. A folded label counts as a row: it stands for the ones it hides.
pub fn few_rows(rows: impl IntoIterator<Item = (bool, f32)>) -> f32 {
    let mut left = FEW_ROWS;
    let rows = rows.into_iter().take_while(|(label, _)| {
        let shown = left > 0;
        left -= usize::from(shown && !label);
        shown
    });
    rows.map(|(_, height)| height).sum()
}

/// The rows of a flat list for `few_rows`, from whether each is a label.
pub fn flat_rows(labels: impl IntoIterator<Item = bool>) -> impl Iterator<Item = (bool, f32)> {
    labels.into_iter().enumerate().map(|(at, label)| (label, if label { label_height(at > 0) } else { SESSIONS.box_step() }))
}

/// How far a label advances its list.
pub fn label_height(spaced: bool) -> f32 {
    LABEL + if spaced { LABEL_GAP } else { ROW_GAP }
}

pub fn label_text(kind: Label, text: impl Into<SharedString>) -> Div {
    let el = div().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).child(text.into());
    match kind {
        Label::Machine => drawn(el.text_color(c("label")), Drawn::Machine),
        Label::Group => drawn(el.font_weight(FontWeight::SEMIBOLD).text_color(c("muted")), Drawn::Group),
    }
}

/// A label that does nothing when it is clicked.
pub fn label(kind: Label, text: impl Into<SharedString>, spaced: bool) -> Div {
    label_row(div(), spaced).child(label_text(kind, text))
}

/// The marks at a row's right end. Give it only marks that show: an empty slot would push the last one in from `EDGE`.
pub fn marks(marks: impl IntoIterator<Item = AnyElement>) -> Div {
    div().flex_none().flex().items_center().gap(z(6.0)).children(marks.into_iter().map(|mark| drawn(div().flex_none().flex(), Drawn::Mark).child(mark)))
}

/// The columns as `shell().section` gives them to a mod.
pub fn spec() -> Value {
    json!({
        "edge": EDGE, "row": ROW, "step": STEP, "rowHeight": ROW_HEIGHT, "rowGap": ROW_GAP, "partGap": PART_GAP, "leaf": LEAF, "label": LABEL, "labelGap": LABEL_GAP,
        "buttonsEnd": BUTTONS_END, "fewRows": FEW_ROWS, "rowsEnd": tokens::size::SECTION_ROWS_END, "hintEnd": tokens::size::SECTION_HINT_END, "countSlot": tokens::size::SECTION_COUNT_SLOT,
    })
}

/// A thing a section draws at a column, for the test that lines up every section (`sections_line_up` in `window/section_tests.rs`).
/// Rows and what is in them carry their level.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drawn {
    Title,
    HeaderEnd,
    Machine,
    Group,
    Hint,
    Row(usize),
    /// The first thing in a row: its icon, or its name when it has none.
    Lead(usize),
    /// The name after an icon.
    Text(usize),
    /// A tag, count or status at a row's right end.
    Mark,
}

/// `el`, whose place the test reads back.
pub fn drawn<E: ParentElement>(el: E, what: Drawn) -> E {
    #[cfg(test)]
    let el = el.child(canvas(move |bounds, _, _| probe::push(what, bounds), |_, _, _, _| ()).absolute().inset_0());
    #[cfg(not(test))]
    let _ = what;
    el
}

#[cfg(test)]
pub mod probe {
    use super::Drawn;
    use gpui::{Bounds, Pixels};
    use std::cell::RefCell;

    thread_local! {
        static DRAWN: RefCell<Vec<(Drawn, Bounds<Pixels>)>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn push(what: Drawn, bounds: Bounds<Pixels>) {
        DRAWN.with_borrow_mut(|all| all.push((what, bounds)));
    }

    /// What was drawn since the last call.
    pub fn take() -> Vec<(Drawn, Bounds<Pixels>)> {
        DRAWN.take()
    }
}
