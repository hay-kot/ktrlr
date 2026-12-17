//! The words of what runs now, with a light that moves through them (Hayden, t-8sd1wtyn).
//!
//! The words are drawn bright under a cover in the page's own colour, which dims them to their resting tone. The
//! cover has a soft gap in its middle, and only the cover moves: it is one sprite the window moves in the finished
//! scene, as a working spinner turns (`status_mark::spinner`), so the light never renders a view again. It shares
//! the spinner's frame cap, so a window that already shows one presents no more often for the light.

use gpui::*;

use super::tokens::motion;
use crate::settings::{color as c, z};

/// How wide the light is, in design px, from dim through bright to dim.
const BAND: f32 = 72.0;
/// The cover is drawn this much smaller than it shows and scaled up by the GPU, so a long line costs a small texture.
const SHRINK: f32 = 4.0;
/// The cover's height before and after its scale: taller than any line, and clipped to the words' box.
const COVER_HEIGHT: f32 = 4.0;
const COVER_STRETCH: f32 = 12.0;
/// The cover's widths, in px. Steps, not the words' own width, because every new size is a new texture in the atlas.
const COVER_WIDTHS: [f32; 4] = [512.0, 1024.0, 2048.0, 4096.0];

/// Whether the light shows on `words`: not when there are none, with reduced motion, nor on a see-through surface, where
/// its cover would show. The words are plain then, so a row whose only sign of running is the light needs a mark.
pub fn lights(words: &str, cx: &App) -> bool {
    !words.is_empty() && !cx.reduce_motion() && c("surface").a >= 1.0
}

/// `words` in `rest`, with the light moving through them while it shows (`lights`). It sits on `surface`. `family` is the
/// words' font when it is not the window's: the light's path is as long as the words are in that font.
pub fn running_light(words: impl Into<SharedString>, size: f32, family: Option<SharedString>, rest: Hsla, window: &Window, cx: &App) -> AnyElement {
    let words: SharedString = words.into();
    let (bright, behind) = (c("foreground"), c("surface"));
    let mut font = window.text_style().font();
    let mut line = div().min_w_0().truncate().text_size(z(size));
    if let Some(family) = family {
        font.family = family.clone();
        line = line.font_family(family);
    }
    if !lights(&words, cx) {
        return line.text_color(rest).child(words).into_any_element();
    }
    let run = TextRun { len: words.len(), font, color: bright, background_color: None, underline: None, strikethrough: None };
    // A title may hold a line break, which shaping one line refuses.
    let flat: SharedString = if words.contains('\n') { words.replace('\n', " ").into() } else { words };
    let width = f32::from(window.text_system().shape_line(flat.clone(), z(size), &[run], None).width());
    let path = Path::over(width, f32::from(z(BAND)));
    let pose = |x: f32| Transformation::scale(gpui::size(SHRINK, COVER_STRETCH)).with_translation(point(px(x), px(0.0)));
    let sweep = TimedTransformation::new(motion::LIGHT).from(pose(path.from)).to(pose(path.to)).with_translation_easing(Easing::EaseInOut).with_max_fps(motion::SCENE_FPS);
    let drawn = path.cover / SHRINK;
    let cover = svg()
        .data(cover_svg(&path).as_bytes())
        .absolute()
        .left(px(-drawn / 2.0))
        .top(relative(0.5))
        .mt(px(-COVER_HEIGHT / 2.0))
        .w(px(drawn))
        .h(px(COVER_HEIGHT))
        .text_color(Hsla { a: cover_alpha(bright, rest, behind), ..behind })
        .with_timed_transformation(sweep);
    line.relative().debug_selector(|| "running-light".into()).text_color(bright).child(flat).child(cover).into_any_element()
}

/// Where the cover's gap goes, in px from the words' left edge.
#[derive(Debug, PartialEq)]
struct Path {
    cover: f32,
    band: f32,
    from: f32,
    to: f32,
}

impl Path {
    /// The gap starts and ends just outside the words, where the easing is slowest: that is the pause between passes.
    fn over(width: f32, band: f32) -> Self {
        let [.., widest] = COVER_WIDTHS;
        let needed = 2.0 * width + band;
        let cover = COVER_WIDTHS.into_iter().find(|w| *w >= needed).unwrap_or(widest);
        // Words past the widest cover are cut off by any pane: the light turns back where the cover still reaches.
        let width = width.min((cover - band) / 2.0);
        Path { cover, band, from: -band / 2.0, to: width + band / 2.0 }
    }
}

/// The cover: opaque, with a gap in its middle whose edges fade.
fn cover_svg(path: &Path) -> String {
    let (w, h) = (path.cover / SHRINK, COVER_HEIGHT);
    let half = path.band / path.cover / 2.0;
    let stops: String = [(-1.0, 1.0), (-0.75, 0.84), (-0.5, 0.5), (-0.25, 0.16), (0.0, 0.0), (0.25, 0.16), (0.5, 0.5), (0.75, 0.84), (1.0, 1.0)]
        .into_iter()
        .map(|(at, alpha)| format!(r#"<stop offset="{:.5}" stop-opacity="{alpha}"/>"#, 0.5 + at * half))
        .collect();
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}"><defs><linearGradient id="g">{stops}</linearGradient></defs><rect width="{w}" height="{h}" fill="url(#g)"/></svg>"#
    )
}

/// How opaque a cover in `behind` must be for `bright` words under it to read as `rest`.
fn cover_alpha(bright: Hsla, rest: Hsla, behind: Hsla) -> f32 {
    let parts = |color: Hsla| {
        let rgba = Rgba::from(color);
        [rgba.r, rgba.g, rgba.b]
    };
    let (bright, rest, behind) = (parts(bright), parts(rest), parts(behind));
    let (mut along, mut whole) = (0.0, 0.0);
    for i in 0..3 {
        along += (bright[i] - rest[i]) * (bright[i] - behind[i]);
        whole += (bright[i] - behind[i]).powi(2);
    }
    if whole <= f32::EPSILON { 0.0 } else { (along / whole).clamp(0.0, 0.95) }
}

#[cfg(test)]
mod tests {
    // gpui's glob import brings its own `test` attribute.
    use std::prelude::v1::test;
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_cover_hides_the_words_at_both_ends_of_its_path() {
        for width in [0.0, 40.0, 300.0, 900.0, 1900.0, 9000.0] {
            let path = Path::over(width, 72.0);
            let reach = width.min((path.cover - 72.0) / 2.0);
            assert!(path.from + path.cover / 2.0 >= reach, "{width}: at the start the cover ends at {}", path.from + path.cover / 2.0);
            assert!(path.to - path.cover / 2.0 <= 0.0, "{width}: at the end the cover starts at {}", path.to - path.cover / 2.0);
            assert!(path.from + 36.0 <= 0.0 && path.to - 36.0 >= reach, "{width}: the light rests outside the words");
        }
    }

    #[test]
    fn words_of_a_similar_length_share_a_cover() {
        assert_eq!(Path::over(120.0, 72.0).cover, Path::over(200.0, 72.0).cover);
    }

    #[test]
    fn covered_words_read_in_the_resting_tone() {
        let (bright, rest, behind) = (hsla(0.0, 0.0, 1.0, 1.0), hsla(0.0, 0.0, 0.6, 1.0), hsla(0.0, 0.0, 0.1, 1.0));
        let alpha = cover_alpha(bright, rest, behind);
        assert!((1.0 - alpha + 0.1 * alpha - 0.6).abs() < 1e-3, "{alpha}");
        assert_eq!(cover_alpha(bright, bright, behind), 0.0);
        assert_eq!(cover_alpha(behind, rest, behind), 0.0, "words in the page's own colour need no cover");
    }

    struct Line(std::rc::Rc<std::cell::Cell<usize>>);

    impl Render for Line {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.0.set(self.0.get() + 1);
            div().w(px(300.0)).child(running_light("Running the tests", 12.0, None, c("muted"), window, cx))
        }
    }

    #[gpui::test]
    fn the_light_renders_no_view_again_and_rests_with_reduced_motion(cx: &mut TestAppContext) {
        let renders = std::rc::Rc::new(std::cell::Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let renders = renders.clone();
            move |_, _| Line(renders)
        });
        cx.run_until_parked();
        let light = cx.debug_bounds("running-light").expect("the light is drawn");
        assert!(light.size.width <= px(300.0), "the cover takes no room: {light:?}");
        cx.update(|_, cx| assert!(lights("Running", cx) && !lights("", cx), "a row with no words to light needs a mark"));
        let before = renders.get();
        for _ in 0..20 {
            cx.executor().advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
        }
        assert_eq!(renders.get(), before, "two seconds of light render nothing");

        cx.update(|window, cx| {
            cx.set_reduce_motion(true);
            window.refresh();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("running-light").is_none(), "reduced motion shows plain words");
    }
}
