//! How full the agent's context window is, in the composer's control row: a small ring and the percent, with the
//! tokens in its tooltip. The daemon fills the view's `context` from the agent's own usage reports; until it has both
//! the tokens and the window the meter is not drawn, since a 0 would read as an empty context.

use gpui::*;
use serde_json::Value;

use super::space;
use crate::settings::{color as c, z};
use crate::ui::{self, tokens};

const RING: f32 = 14.0;
const STROKE: f32 = 2.0;
/// Segments of a full circle: enough that a 14 px ring reads round.
const SEGMENTS: usize = 48;
/// From here on the ring takes the warning colour: the agent compacts or stops soon.
const NEARLY_FULL: u64 = 80;

/// The view's `context` as the meter reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Fill {
    pub used: u64,
    pub window: u64,
    pub percent: u64,
}

pub(super) fn fill_of(view: &Value) -> Option<Fill> {
    let context = &view["context"];
    let window = context["window"].as_u64().filter(|w| *w > 0)?;
    Some(Fill { used: context["used"].as_u64()?, window, percent: context["percent"].as_u64()?.min(100) })
}

/// "117k", "1M", "1.5M": a token count as short as the tooltip needs.
pub(super) fn tokens_word(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{}k", (n as f64 / 1_000.0).round() as u64),
        _ => {
            let millions = (n as f64 / 100_000.0).round() / 10.0;
            if millions.fract() == 0.0 { format!("{}M", millions as u64) } else { format!("{millions:.1}M") }
        }
    }
}

pub(super) fn tip(fill: Fill) -> String {
    format!("Context: {} of {} tokens used ({}%)", tokens_word(fill.used), tokens_word(fill.window), fill.percent)
}

pub(super) fn meter(view: &Value) -> Option<AnyElement> {
    let fill = fill_of(view)?;
    let ink = c(if fill.percent >= NEARLY_FULL { "warning" } else { "dim" });
    let track = tokens::tint(ink, tokens::Tint::Edge);
    let share = fill.percent as f32 / 100.0;
    let ring = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let center = bounds.center();
            let radius = (f32::from(bounds.size.width.min(bounds.size.height)) - f32::from(z(STROKE))) / 2.0;
            let at = |turn: f32| {
                let angle = turn * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                center + point(px(radius * angle.cos()), px(radius * angle.sin()))
            };
            let arc = |to: f32| {
                let steps = ((SEGMENTS as f32 * to).ceil() as usize).max(1);
                let mut path = PathBuilder::stroke(z(STROKE));
                path.move_to(at(0.0));
                for step in 1..=steps {
                    path.line_to(at(to * step as f32 / steps as f32));
                }
                path.build().ok()
            };
            if let Some(path) = arc(1.0) {
                window.paint_path(path, track);
            }
            if share > 0.0
                && let Some(path) = arc(share)
            {
                window.paint_path(path, ink);
            }
        },
    )
    .size(z(RING))
    .flex_none();
    Some(
        div()
            .id("conversation-context")
            .flex()
            .flex_none()
            .items_center()
            .gap(z(space::TIGHT))
            .h(z(20.0))
            .px(z(6.0))
            .text_size(z(tokens::text::CAPTION))
            .text_color(ink)
            .tooltip(ui::tip(tip(fill)))
            .child(ring)
            .child(format!("{}%", fill.percent))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Fill, fill_of, tip, tokens_word};

    #[test]
    fn the_meter_reads_the_views_context_and_is_absent_while_it_is_unknown() {
        assert_eq!(fill_of(&json!({"context": {"used": 117000, "window": 1000000, "percent": 11}})), Some(Fill { used: 117000, window: 1000000, percent: 11 }));
        assert_eq!(fill_of(&json!({})), None, "an older daemon, or an agent that has not reported yet");
        assert_eq!(fill_of(&json!({"context": {"used": 5, "window": 0, "percent": 0}})), None);
    }

    #[test]
    fn the_tooltip_names_the_tokens_short() {
        assert_eq!(tip(Fill { used: 117_400, window: 1_000_000, percent: 11 }), "Context: 117k of 1M tokens used (11%)");
        assert_eq!(tip(Fill { used: 41_000, window: 258_400, percent: 15 }), "Context: 41k of 258k tokens used (15%)");
        assert_eq!(tokens_word(950), "950");
        assert_eq!(tokens_word(1_450_000), "1.5M");
    }
}
