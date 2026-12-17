//! Endless motion that costs no redraw. GPUI moves the icon in the scene it has already painted, so a step presents a
//! frame and rebuilds no view. A timer or `request_animation_frame` redraws the whole window on each step instead.
//!
//! Give the result to `gpui::Svg::with_timed_transformation`: only an svg can move this way, not text or a `div`. Put a
//! light over text as an svg of its own, in a box that clips it. Every motion runs on one clock, so equal periods stay in step.

use std::time::Duration;

use gpui::{Pixels, TimedTransformation, Transformation, point, px};

/// One clockwise turn per `period`: a spinner.
pub fn turning(period: Duration, max_fps: f32) -> TimedTransformation {
    TimedTransformation::rotation(period, Transformation::default()).with_max_fps(max_fps)
}

/// From its own place to `distance` right of it once per `period`, then from the start again: a light that passes over
/// something. Linear, unless the caller adds `with_translation_easing`.
pub fn sweeping(period: Duration, distance: Pixels, max_fps: f32) -> TimedTransformation {
    TimedTransformation::new(period).to(Transformation::translate(point(distance, px(0.)))).with_max_fps(max_fps)
}
