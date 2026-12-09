//! The image view's zoom and pan, as numbers: how big the image shows, where it sits in the scrolled area, and the
//! scroll offset that keeps one image pixel under the pointer while the zoom changes. Points are the view's (gpui
//! pixels); a scale is points per image pixel, so 1.0 is 100%.

use super::picture::fit;

/// How the image is sized: fitted to the pane's width (never past its own pixels), or at a scale.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Zoom {
    #[default]
    Fit,
    Scale(f32),
}

/// The levels Cmd +/- and the buttons step through.
const STEPS: [f32; 15] = [0.05, 0.1, 0.25, 0.33, 0.5, 0.67, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0];
pub(super) const MIN: f32 = STEPS[0];
pub(super) const MAX: f32 = STEPS[STEPS.len() - 1];
/// A level this close to a step counts as on it, so a step from 100% goes to 125%, not to 100% again.
const ON_STEP: f32 = 1e-3;

/// The scale `zoom` shows an image of `pixels` at, in a pane `available` points wide.
pub(super) fn scale_of(zoom: Zoom, pixels: (u32, u32), available: f32) -> f32 {
    match zoom {
        Zoom::Fit => fit(pixels, available).0 / pixels.0.max(1) as f32,
        Zoom::Scale(s) => s,
    }
}

/// The image's shown size at `scale`.
pub(super) fn shown_at(pixels: (u32, u32), scale: f32) -> (f32, f32) {
    (pixels.0.max(1) as f32 * scale, pixels.1.max(1) as f32 * scale)
}

pub(super) fn step_in(scale: f32) -> f32 {
    STEPS.into_iter().find(|s| *s > scale * (1.0 + ON_STEP)).unwrap_or(MAX)
}

pub(super) fn step_out(scale: f32) -> f32 {
    STEPS.into_iter().rev().find(|s| *s < scale * (1.0 - ON_STEP)).unwrap_or(MIN)
}

/// A trackpad pinch: `delta` 0.1 grows the image by a tenth.
pub(super) fn pinched(scale: f32, delta: f32) -> f32 {
    (scale * (1.0 + delta)).clamp(MIN, MAX)
}

/// Cmd+scroll by `dy` points: up (positive) zooms in, smoothly, a hundred points to double.
pub(super) fn wheel(scale: f32, dy: f32) -> f32 {
    (scale * (dy * WHEEL_RATE).exp()).clamp(MIN, MAX)
}

/// ln 2 / 100: a hundred points of scroll double the scale.
const WHEEL_RATE: f32 = std::f32::consts::LN_2 / 100.0;

/// The level as the top bar shows it: `37%`.
pub(super) fn percent(scale: f32) -> String {
    format!("{}%", (scale * 100.0).round() as i64)
}

/// The scrolled area's size and where the image sits in it, for a `viewport` and an image `shown` at that size with
/// `margin` around it: centered across while it is narrower than the pane, at the margin once it is wider (so its
/// left edge can be scrolled to), and always at the top margin.
pub(super) fn layout(viewport: (f32, f32), shown: (f32, f32), margin: f32) -> ((f32, f32), (f32, f32)) {
    let content = (viewport.0.max(shown.0 + margin * 2.0), viewport.1.max(shown.1 + margin * 2.0));
    (content, ((content.0 - shown.0) / 2.0, margin))
}

/// A scroll offset kept in the scrolled area: gpui offsets are zero or negative, down to the content's overflow.
pub(super) fn clamp_offset(offset: (f32, f32), content: (f32, f32), viewport: (f32, f32)) -> (f32, f32) {
    let low = |c: f32, v: f32| -(c - v).max(0.0);
    (offset.0.clamp(low(content.0, viewport.0), 0.0), offset.1.clamp(low(content.1, viewport.1), 0.0))
}

/// The image pixel at `at` (window points) on an image whose top-left corner is at `origin`, shown at `scale`.
pub(super) fn pixel_at(at: (f32, f32), origin: (f32, f32), scale: f32) -> (f32, f32) {
    ((at.0 - origin.0) / scale, (at.1 - origin.1) / scale)
}

/// The scroll offset that puts image pixel `anchor` under `cursor` (window points) once the image shows at `scale`,
/// in a viewport whose top-left corner is at `viewport_origin`: the image's top-left corner lands at
/// `viewport_origin + offset + image_in_content`, so the offset is what is left over. Kept in the scrolled area.
pub(super) fn anchored_offset(cursor: (f32, f32), anchor: (f32, f32), scale: f32, viewport_origin: (f32, f32), viewport: (f32, f32), content: (f32, f32), image_in_content: (f32, f32)) -> (f32, f32) {
    let want = |c: f32, a: f32, v: f32, i: f32| c - a * scale - v - i;
    clamp_offset((want(cursor.0, anchor.0, viewport_origin.0, image_in_content.0), want(cursor.1, anchor.1, viewport_origin.1, image_in_content.1)), content, viewport)
}

#[cfg(test)]
mod tests {
    use super::super::data::Region;
    use super::super::picture::{region_of, shown_rect};
    use super::*;

    #[test]
    fn fit_is_the_pane_width_and_never_past_the_images_own_pixels() {
        assert_eq!(scale_of(Zoom::Fit, (2000, 1000), 500.0), 0.25);
        assert_eq!(scale_of(Zoom::Fit, (300, 200), 500.0), 1.0);
        assert_eq!(scale_of(Zoom::Scale(3.0), (300, 200), 500.0), 3.0);
        assert_eq!(shown_at((300, 200), 0.5), (150.0, 100.0));
    }

    #[test]
    fn steps_go_to_the_next_level_and_stop_at_the_ends() {
        assert_eq!(step_in(1.0), 1.25);
        assert_eq!(step_out(1.0), 0.75);
        assert_eq!(step_in(0.37), 0.5, "from a fitted level, the next step up");
        assert_eq!(step_out(0.37), 0.33);
        assert_eq!(step_in(1.0005), 1.25, "a level a hair off a step counts as on it");
        assert_eq!(step_in(MAX), MAX);
        assert_eq!(step_out(MIN), MIN);
        assert_eq!(step_out(0.01), MIN, "below every step, the smallest");
    }

    #[test]
    fn pinch_and_wheel_scale_smoothly_and_stay_in_range() {
        assert!((pinched(1.0, 0.1) - 1.1).abs() < 1e-6);
        assert_eq!(pinched(MAX, 0.5), MAX);
        assert_eq!(pinched(MIN, -0.5), MIN);
        assert!((wheel(1.0, 100.0) - 2.0).abs() < 1e-4, "a hundred points up doubles");
        assert!((wheel(1.0, -100.0) - 0.5).abs() < 1e-4, "and down halves");
        assert_eq!(wheel(1.0, 0.0), 1.0);
        assert_eq!(wheel(7.0, 1000.0), MAX);
    }

    #[test]
    fn the_level_reads_as_a_whole_percent() {
        assert_eq!(percent(0.3712), "37%");
        assert_eq!(percent(1.0), "100%");
        assert_eq!(percent(3.0), "300%");
    }

    #[test]
    fn a_narrow_image_is_centered_and_a_wide_one_starts_at_the_margin() {
        let (content, at) = layout((1000.0, 800.0), (400.0, 300.0), 28.0);
        assert_eq!((content, at), ((1000.0, 800.0), (300.0, 28.0)));
        let (content, at) = layout((1000.0, 800.0), (3000.0, 2000.0), 28.0);
        assert_eq!((content, at), ((3056.0, 2056.0), (28.0, 28.0)), "the left edge can be scrolled to");
    }

    #[test]
    fn an_offset_stays_inside_the_scrolled_area() {
        assert_eq!(clamp_offset((50.0, 50.0), (3000.0, 2000.0), (1000.0, 800.0)), (0.0, 0.0));
        assert_eq!(clamp_offset((-9000.0, -9000.0), (3000.0, 2000.0), (1000.0, 800.0)), (-2000.0, -1200.0));
        assert_eq!(clamp_offset((-10.0, -10.0), (1000.0, 800.0), (1000.0, 800.0)), (0.0, 0.0), "nothing to scroll");
    }

    /// The whole round trip a zoom makes: read the pixel under the pointer, zoom, lay out, scroll; the same pixel is
    /// under the pointer again.
    #[test]
    fn zooming_keeps_the_pixel_under_the_pointer() {
        let (pixels, viewport, viewport_origin, margin) = ((2000, 1500), (1000.0, 800.0), (200.0, 90.0), 28.0);
        let cursor = (640.0, 410.0);
        let mut offset = (0.0, 0.0);
        let mut scale = scale_of(Zoom::Fit, pixels, viewport.0 - margin * 2.0);
        for next in [1.0, 3.0, 0.5, 8.0, 0.25] {
            let (_, at) = layout(viewport, shown_at(pixels, scale), margin);
            let origin = (viewport_origin.0 + offset.0 + at.0, viewport_origin.1 + offset.1 + at.1);
            let anchor = pixel_at(cursor, origin, scale);
            let (content, at) = layout(viewport, shown_at(pixels, next), margin);
            offset = anchored_offset(cursor, anchor, next, viewport_origin, viewport, content, at);
            let origin = (viewport_origin.0 + offset.0 + at.0, viewport_origin.1 + offset.1 + at.1);
            let after = pixel_at(cursor, origin, next);
            // On an axis scrolled to its end the clamp wins: the image can't move past its edge to put the pixel back.
            let at_end = |o: f32, c: f32, v: f32| o == 0.0 || o == -(c - v).max(0.0);
            for (axis, (got, want)) in [(after.0, anchor.0), (after.1, anchor.1)].into_iter().enumerate() {
                let (o, c, v) = if axis == 0 { (offset.0, content.0, viewport.0) } else { (offset.1, content.1, viewport.1) };
                assert!((got - want).abs() < 1e-2 || at_end(o, c, v), "{scale} -> {next}, axis {axis}: {want} moved to {got}");
            }
            scale = next;
        }
    }

    /// The task's check: one box on the image, drawn at 50%, 100% and 300%, is the same image pixels each time, and
    /// a stored region's box grows with the zoom.
    #[test]
    fn a_region_maps_to_the_same_image_pixels_at_any_zoom() {
        let pixels = (1600, 1200);
        let region = Region { x: 400, y: 300, w: 160, h: 90 };
        let at_100 = shown_rect(region, pixels, shown_at(pixels, 1.0));
        for scale in [0.5, 1.0, 3.0] {
            let shown = shown_at(pixels, scale);
            let (x, y, w, h) = shown_rect(region, pixels, shown);
            assert_eq!((x, y, w, h), (at_100.0 * scale, at_100.1 * scale, at_100.2 * scale, at_100.3 * scale), "the box scales at {scale}");
            assert_eq!(region_of((x, y), (x + w, y + h), pixels, shown), Some(region), "drawn at {scale}");
        }
        // The pointer at 300% picks single pixels the 50% view cannot.
        assert_eq!(region_of((1200.0, 900.0), (1203.0, 903.0), pixels, shown_at(pixels, 3.0)), Some(Region { x: 400, y: 300, w: 1, h: 1 }));
    }
}
