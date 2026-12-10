//! An agent's status as one mark, the same in every row and tab: working spins, blocked asks, done
//! and idle are a check (the accent while the turn is unseen, dim after). The colour and the words
//! come from `status::AgentStatus`, so a mark and a chip for one status always agree.

use gpui::*;

use super::tokens::motion;
use crate::settings::{color as c, z};
use crate::status::{AgentStatus, RunStatus};

const CHECK: &[u8] = include_bytes!("../../assets/sessions/check.svg");
const SPINNER: &[u8] = include_bytes!("../../assets/sessions/spinner.svg");
const ALERT: &[u8] = include_bytes!("../../assets/sessions/alert.svg");

/// `status`'s mark at `size` (`sidebar_icons::ROW_ICON` on a row).
pub fn status_mark(status: AgentStatus, size: f32) -> AnyElement {
    let color = c(status.token());
    match status {
        AgentStatus::Working => spinner(size, color).into_any_element(),
        AgentStatus::Blocked => glyph(ALERT, size, color).into_any_element(),
        AgentStatus::Done | AgentStatus::Idle => glyph(CHECK, size, color).into_any_element(),
    }
}

/// A run's mark at `size`: a spinner while it waits or runs, a check when it succeeded, a cross when it failed or was
/// stopped, in the status's own colour.
pub fn run_mark(status: RunStatus, size: f32) -> AnyElement {
    let color = c(status.token());
    match status {
        RunStatus::Queued | RunStatus::Running => spinner(size, color).into_any_element(),
        RunStatus::Succeeded => glyph(CHECK, size, color).into_any_element(),
        RunStatus::Failed | RunStatus::Cancelled => super::icon(super::Icon::Close, size, color).into_any_element(),
    }
}

/// A working spinner, moved in the scene each frame without re-rendering the window.
pub fn spinner(size: f32, color: Hsla) -> impl IntoElement {
    glyph(SPINNER, size, color).with_timed_transformation(TimedTransformation::rotation(motion::SPIN, Transformation::default()).with_max_fps(30.0))
}

fn glyph(data: &'static [u8], size: f32, color: Hsla) -> Svg {
    svg().data(data).size(z(size)).flex_none().text_color(color)
}
