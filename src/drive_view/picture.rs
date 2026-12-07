//! An image in the reader: fitted to the pane's width, never larger than its own pixels, and pasted in from the
//! clipboard as a new file of the shown folder. A drag on it draws a box that a comment covers, and each region
//! comment shows as a numbered box. Regions are kept in the image's own pixels (`region_of`, `shown_rect`), so the
//! reader's width, zoom and the display's scale never move them.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::DriveView;
use super::comments::{Place, arrange};
use super::data::{DocComment, Document, Region};
use super::images;
use crate::settings::{DRAG, color as c, z};
use crate::ui::{self, tokens};

/// The image's shown width and height: the pane's width at most, its own pixels at most, in proportion.
pub(super) fn fit(pixels: (u32, u32), available: f32) -> (f32, f32) {
    let (w, h) = (pixels.0.max(1) as f32, pixels.1.max(1) as f32);
    let shown = w.min(available.max(1.0));
    (shown, shown * h / w)
}

/// Rounding slack: a region shown and read back must cover the same pixels, through float error.
const SLACK: f32 = 1e-3;

/// The pixels a box from `a` to `b` covers, both points in the shown image (0,0 at its top-left corner, `shown` its
/// size), as a region of the image's own `pixels`. Every pixel the box touches is in it; the box is clipped to the
/// image. None when nothing of the image is inside it.
pub(super) fn region_of(
    a: (f32, f32),
    b: (f32, f32),
    pixels: (u32, u32),
    shown: (f32, f32),
) -> Option<Region> {
    let (sx, sy) = (
        pixels.0 as f32 / shown.0.max(SLACK),
        pixels.1 as f32 / shown.1.max(SLACK),
    );
    let span = |from: f32, to: f32, scale: f32, size: u32| -> Option<(u32, u32)> {
        let low = (from.min(to) * scale + SLACK)
            .floor()
            .clamp(0.0, size as f32) as u32;
        let high = (from.max(to) * scale - SLACK)
            .ceil()
            .clamp(0.0, size as f32) as u32;
        (high > low).then_some((low, high - low))
    };
    let (x, w) = span(a.0, b.0, sx, pixels.0)?;
    let (y, h) = span(a.1, b.1, sy, pixels.1)?;
    Some(Region { x, y, w, h })
}

/// Where `region` shows on an image of `pixels` drawn at `shown`: left, top, width and height.
pub(super) fn shown_rect(
    region: Region,
    pixels: (u32, u32),
    shown: (f32, f32),
) -> (f32, f32, f32, f32) {
    let (sx, sy) = (
        shown.0 / pixels.0.max(1) as f32,
        shown.1 / pixels.1.max(1) as f32,
    );
    (
        region.x as f32 * sx,
        region.y as f32 * sy,
        region.w as f32 * sx,
        region.h as f32 * sy,
    )
}

/// A drag shorter than this either way is a click: it picks a box instead of drawing one.
const CLICK: f32 = 4.0;

/// What the image view keeps between frames.
#[derive(Default)]
pub(super) struct Marking {
    /// The shown image's bounds in the window, from the last frame.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// A box being drawn: where the press was and where the pointer is, in window coordinates.
    drag: Option<(Point<Pixels>, Point<Pixels>)>,
    pub(super) scroll: ScrollHandle,
}

impl DriveView {
    pub(super) fn render_picture(&self, doc: &Document, cx: &mut Context<Self>) -> AnyElement {
        let source = images::source(
            self.backend.clone(),
            doc.project.clone(),
            doc.path.clone(),
            doc.modified.clone(),
        );
        let pane = self.pane_width.clone();
        let margin = z(PICTURE_MARGIN);
        let measure = canvas(
            {
                let pane: Rc<Cell<Pixels>> = pane.clone();
                move |bounds, window, _| {
                    if pane.replace(bounds.size.width) != bounds.size.width {
                        window.on_next_frame(|window, _| window.refresh());
                    }
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let picture = match doc.pixels {
            Some(pixels) => {
                let shown = fit(pixels, f32::from(pane.get() - margin * 2.0));
                self.render_marked(source, pixels, shown, cx)
            }
            // A header the daemon could not read: the image sizes itself and takes no marks.
            None => div()
                .relative()
                .flex_none()
                .max_w_full()
                .child(img(source).max_w_full())
                .into_any_element(),
        };
        div()
            .id("drive-picture")
            .debug_selector(|| "drive-picture".into())
            .relative()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.marking.scroll)
            .child(measure)
            .child(div().flex().justify_center().p(margin).child(picture))
            .into_any_element()
    }

    /// The image at its shown size with a box per region comment, the box being drawn, and the one the open composer is
    /// for.
    fn render_marked(
        &self,
        source: ImageSource,
        pixels: (u32, u32),
        shown: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bounds = self.marking.bounds.clone();
        // Pinned to the corner: an absolute element with no inset sits where it would flow, under the image, and the
        // bounds it records would put every pointer above the image.
        let record = canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full();
        let all: Vec<&DocComment> = if self.can_comment() {
            self.comments.data.all().collect()
        } else {
            Vec::new()
        };
        let marks: Vec<AnyElement> = arrange(&all, "")
            .iter()
            .enumerate()
            .filter_map(|(ix, placed)| match placed.place {
                Place::Region(region) => {
                    let active =
                        self.comments.active.as_deref() == Some(placed.comment.id.as_str());
                    Some(mark(
                        ix,
                        shown_rect(region, pixels, shown),
                        active,
                        placed.comment.sent,
                    ))
                }
                _ => None,
            })
            .collect();
        let pending = self
            .comments
            .composer
            .as_ref()
            .and_then(|c| c.region())
            .map(|r| drawing(shown_rect(r, pixels, shown)));
        let drawing_now = self.marking.drag.map(|(a, b)| {
            let origin = self.marking.bounds.get().origin;
            let (a, b) = (a - origin, b - origin);
            let (left, top) = (
                f32::from(a.x.min(b.x)).max(0.0),
                f32::from(a.y.min(b.y)).max(0.0),
            );
            let (right, bottom) = (
                f32::from(a.x.max(b.x)).min(shown.0),
                f32::from(a.y.max(b.y)).min(shown.1),
            );
            drawing((left, top, (right - left).max(0.0), (bottom - top).max(0.0)))
        });
        let commentable = self.can_comment() && self.comments.composer.is_none();
        div()
            .id("drive-picture-image")
            .debug_selector(|| "drive-picture-image".into())
            .relative()
            .flex_none()
            .w(px(shown.0))
            .h(px(shown.1))
            .child(img(source).size_full())
            .child(record)
            .children(marks)
            .children(pending)
            .children(drawing_now)
            .when(commentable, |d| {
                d.cursor(CursorStyle::Crosshair).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        // The press stops here, so the view's own click-to-focus never sees it: take the keyboard
                        // here, which Cmd+V needs to paste into this folder.
                        cx.stop_propagation();
                        if !this.focus.contains_focused(window, cx) {
                            window.focus(&this.focus, cx);
                        }
                        this.marking.drag = Some((event.position, event.position));
                        cx.notify();
                    }),
                )
            })
            .when(self.marking.drag.is_some(), |d| {
                d.child(Self::draw_listener(pixels, shown, cx))
            })
            .into_any_element()
    }

    /// Follows the pointer from the window's capture phase while a box is drawn, so a drag past the image's edge
    /// still ends it.
    fn draw_listener(pixels: (u32, u32), shown: (f32, f32), cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let v = view.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let _ = v.update(cx, |this, cx| {
                        let Some((_, to)) = &mut this.marking.drag else {
                            return;
                        };
                        *to = ev.position;
                        cx.notify();
                    });
                });
                let v = view.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                        let _ = v.update(cx, |this, cx| {
                            this.end_drawing(ev.position, pixels, shown, window, cx)
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0()
        .into_any_element()
    }

    /// A drag drew a box: the composer opens under it for a comment on its region. A click picks the box under it.
    fn end_drawing(
        &mut self,
        at: Point<Pixels>,
        pixels: (u32, u32),
        shown: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((from, _)) = self.marking.drag.take() else {
            return;
        };
        cx.notify();
        let bounds = self.marking.bounds.get();
        let local = |p: Point<Pixels>| {
            (
                f32::from(p.x - bounds.origin.x),
                f32::from(p.y - bounds.origin.y),
            )
        };
        let (a, b) = (local(from), local(at));
        if (a.0 - b.0).abs() < CLICK && (a.1 - b.1).abs() < CLICK {
            if let Some(id) = self.box_at(a, pixels, shown) {
                self.go_to_comment(&id, cx);
            }
            return;
        }
        let Some(region) = region_of(a, b, pixels, shown) else {
            return;
        };
        let (left, top, _, height) = shown_rect(region, pixels, shown);
        self.open_region_composer(
            region,
            bounds.origin + point(px(left), px(top + height)),
            window,
            cx,
        );
    }

    /// The comment whose box is under `at` (shown coordinates), the smallest when boxes overlap.
    fn box_at(&self, at: (f32, f32), pixels: (u32, u32), shown: (f32, f32)) -> Option<String> {
        let all: Vec<&DocComment> = self.comments.data.all().collect();
        arrange(&all, "")
            .into_iter()
            .filter_map(|p| match p.place {
                Place::Region(r) => {
                    let (x, y, w, h) = shown_rect(r, pixels, shown);
                    (at.0 >= x && at.0 <= x + w && at.1 >= y && at.1 <= y + h)
                        .then(|| (w * h, p.comment.id.clone()))
                }
                _ => None,
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id)| id)
    }

    /// Scrolls the image so the box of `region` is in view.
    pub(super) fn reveal_region(&mut self, region: Region, pixels: (u32, u32)) {
        let shown = fit(
            pixels,
            f32::from(self.pane_width.get() - z(PICTURE_MARGIN) * 2.0),
        );
        let (_, top, _, _) = shown_rect(region, pixels, shown);
        let offset = (top + f32::from(z(PICTURE_MARGIN)) - f32::from(z(REVEAL_ROOM))).max(0.0);
        self.marking.scroll.set_offset(point(px(0.0), px(-offset)));
    }

    /// Cmd+V (Ctrl+Shift+V off macOS) with an image on the clipboard writes it as a new file into the folder of the
    /// open document, or the top of the project, then opens it. Answers false when the clipboard holds no image, so
    /// the paste goes on to whatever else wants it.
    pub(super) fn paste_image(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(project) = self.project.clone().filter(|_| self.file.is_none()) else {
            return false;
        };
        let Some(image) = cx.read_from_clipboard().and_then(|item| {
            item.into_entries().find_map(|entry| match entry {
                ClipboardEntry::Image(image) => Some(image),
                _ => None,
            })
        }) else {
            return false;
        };
        let folder = self
            .path
            .as_deref()
            .and_then(|p| p.rsplit_once('/'))
            .map(|(dir, _)| dir.to_owned())
            .unwrap_or_default();
        let stamp = utc_stamp(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        );
        let asked = project.clone();
        self.load(
            window,
            cx,
            move |b| {
                let (bytes, extension) = storable(image)?;
                let name = format!("screenshot-{stamp}.{extension}");
                let path = if folder.is_empty() {
                    name
                } else {
                    format!("{folder}/{name}")
                };
                b.upload(&project, &path, &bytes).map_err(|e| e.message)
            },
            move |this, result: Result<String, String>, window, cx| match result {
                Ok(path) if this.project.as_deref() == Some(asked.as_str()) => {
                    this.load_entries(window, cx);
                    this.open(Some(asked), Some(path), window, cx);
                }
                Ok(_) => {}
                Err(e) => this.notice("Couldn't paste the image", &e, true, cx),
            },
        );
        true
    }
}

/// `2026-12-06-201530`: a UTC time for a pasted file's name, which sorts as it reads.
fn utc_stamp(secs: u64) -> String {
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    let (year, month, day) = crate::ui::time::civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}-{:02}{:02}{:02}",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// Room around the picture, as the reader leaves around its text.
const PICTURE_MARGIN: f32 = 28.0;
/// Room left above a box the image scrolls to.
const REVEAL_ROOM: f32 = 60.0;

/// What a region's box shows as: at rest, the one the person selected (its card is highlighted), or being drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
enum BoxLook {
    Rest,
    Selected,
    Drawing,
}

/// A box's edge and fill. The fill is never more than a wash, so the image under the box stays visible
/// (Hayden, t-m6o5c547: a selected box filled with `comment_mark` hid what it pointed at). Selected takes the
/// warm edge its highlighted card wears.
fn box_colors(look: BoxLook) -> (Hsla, Option<Hsla>) {
    let edge = match look {
        BoxLook::Rest => c("info"),
        BoxLook::Selected => ui::warm(),
        BoxLook::Drawing => c(DRAG),
    };
    (
        edge,
        (look != BoxLook::Rest).then(|| tokens::tint(edge, tokens::Tint::Wash)),
    )
}

/// A region comment's box over the image: an `info` edge, as the text marks are `info` tints, with its card's number.
fn mark(
    ix: usize,
    (left, top, width, height): (f32, f32, f32, f32),
    active: bool,
    sent: bool,
) -> AnyElement {
    let (edge, fill) = box_colors(if active {
        BoxLook::Selected
    } else {
        BoxLook::Rest
    });
    let number = div()
        .absolute()
        .top(z(-1.0))
        .left(z(-1.0))
        .flex()
        .items_center()
        .justify_center()
        .min_w(z(18.0))
        .h(z(18.0))
        .px(z(4.0))
        .rounded(z(tokens::radius::SM))
        .bg(edge)
        .font_family(ui::mono())
        .text_size(z(tokens::text::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::button::ink_on(edge))
        .child((ix + 1).to_string());
    div()
        .debug_selector(move || format!("drive-picture-mark-{ix}"))
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .h(px(height))
        .border_2()
        .border_color(edge)
        .rounded(z(tokens::radius::SM))
        .when_some(fill, |d, fill| d.bg(fill))
        .when(sent && !active, |d| d.opacity(tokens::fade::INACTIVE))
        .child(number)
        .into_any_element()
}

/// The box being drawn, and the one the open composer is for: in the drag colour.
fn drawing((left, top, width, height): (f32, f32, f32, f32)) -> AnyElement {
    let (edge, fill) = box_colors(BoxLook::Drawing);
    div()
        .debug_selector(|| "drive-picture-drawing".into())
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .h(px(height))
        .border_2()
        .border_color(edge)
        .rounded(z(tokens::radius::SM))
        .when_some(fill, |d, fill| d.bg(fill))
        .into_any_element()
}

/// The clipboard image as bytes the reader shows: png, jpeg, gif and webp as they are, anything else (a TIFF from a
/// macOS screenshot, a BMP) as PNG.
fn storable(image: Image) -> Result<(Vec<u8>, &'static str), String> {
    match image.format {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::Webp => {
            Ok((image.bytes, image.format.extension()))
        }
        _ => {
            let decoded = ::image::load_from_memory(&image.bytes)
                .map_err(|e| format!("the clipboard image does not decode: {e}"))?;
            let mut out = std::io::Cursor::new(Vec::new());
            decoded
                .write_to(&mut out, ::image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            Ok((out.into_inner(), "png"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BoxLook, Region, box_colors, fit, region_of, shown_rect, utc_stamp};

    #[test]
    fn a_region_drawn_at_one_scale_covers_the_same_pixels_at_another() {
        let pixels = (2880, 1800);
        // Drawn on a Retina screenshot fitted to a 720 pt column: a quarter of its pixels each way.
        let narrow = fit(pixels, 720.0);
        let region = region_of((100.0, 50.0), (40.0, 20.0), pixels, narrow).unwrap();
        assert_eq!(
            region,
            Region {
                x: 160,
                y: 80,
                w: 240,
                h: 120
            }
        );
        // The same region in a wider pane, at a zoomed reader and at the image's own size, reads back as itself.
        for available in [1000.0, 1333.3, 2880.0, 5000.0, 333.0] {
            let shown = fit(pixels, available);
            let (x, y, w, h) = shown_rect(region, pixels, shown);
            assert_eq!(
                region_of((x, y), (x + w, y + h), pixels, shown),
                Some(region),
                "at {available}"
            );
        }
    }

    #[test]
    fn a_region_takes_every_pixel_the_box_touches_and_stays_in_the_image() {
        let pixels = (100, 50);
        assert_eq!(
            region_of((10.4, 5.5), (20.2, 9.9), pixels, (100.0, 50.0)),
            Some(Region {
                x: 10,
                y: 5,
                w: 11,
                h: 5
            })
        );
        assert_eq!(
            region_of((-30.0, -30.0), (500.0, 500.0), pixels, (100.0, 50.0)),
            Some(Region {
                x: 0,
                y: 0,
                w: 100,
                h: 50
            })
        );
        assert_eq!(
            region_of((120.0, 10.0), (150.0, 20.0), pixels, (100.0, 50.0)),
            None,
            "a box outside the image"
        );
        assert_eq!(
            region_of((10.0, 10.0), (10.0, 20.0), pixels, (100.0, 50.0)),
            None,
            "no width"
        );
    }

    #[test]
    fn a_pasted_file_is_named_by_its_utc_time() {
        assert_eq!(utc_stamp(0), "1970-01-01-000000");
        assert_eq!(utc_stamp(1_765_052_130), "2025-12-06-201530");
        assert_eq!(utc_stamp(951_782_400), "2000-02-29-000000");
    }

    #[test]
    fn a_region_box_never_fills_more_than_a_wash_and_a_selected_one_stands_out() {
        let wash = crate::ui::tokens::Tint::Wash.alpha();
        for look in [BoxLook::Rest, BoxLook::Selected, BoxLook::Drawing] {
            let (edge, fill) = box_colors(look);
            if let Some(fill) = fill {
                assert!(
                    fill.a <= edge.a * wash + f32::EPSILON,
                    "{look:?} fills at {}, more than a wash",
                    fill.a
                );
            }
        }
        assert_eq!(
            box_colors(BoxLook::Rest).1,
            None,
            "a box at rest is an outline only"
        );
        assert_ne!(
            box_colors(BoxLook::Selected).0,
            box_colors(BoxLook::Rest).0,
            "the selected box has its own edge"
        );
    }

    mod pointer {
        use std::sync::{Arc, Mutex};

        use gpui::{
            Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px,
        };
        use serde_json::json;

        use super::super::super::data::{
            Document, Entry, FileBytes, FileError, Moved, Project, ProjectKind, Projects,
            ReadError, Region, WriteError,
        };
        use super::super::super::{Backend, DriveView, Kind};

        #[derive(Default)]
        struct Picture {
            pixels: (u32, u32),
            uploads: Mutex<Vec<(String, String, Vec<u8>)>>,
        }

        impl Backend for Picture {
            fn projects(&self) -> Result<Projects, String> {
                Ok(Projects {
                    projects: vec![Project {
                        id: "local/drive/demo".into(),
                        machine: "local".into(),
                        kind: ProjectKind::Repo,
                        name: "demo".into(),
                        documents: 1,
                        root: None,
                    }],
                    unreachable: vec![],
                })
            }
            fn list(&self, _: &str) -> Result<Vec<Entry>, String> {
                Ok(vec![Entry {
                    path: "shot.png".into(),
                    kind: Kind::Image,
                    title: None,
                    modified: String::new(),
                    tags: Vec::new(),
                }])
            }
            fn read(&self, project: &str, path: &str) -> Result<Document, ReadError> {
                Ok(Document {
                    project: project.into(),
                    path: path.into(),
                    kind: Kind::Image,
                    title: None,
                    front_matter: None,
                    body: String::new(),
                    modified: String::new(),
                    pixels: Some(self.pixels),
                })
            }
            fn upload(
                &self,
                project: &str,
                path: &str,
                bytes: &[u8],
            ) -> Result<String, WriteError> {
                self.uploads
                    .lock()
                    .unwrap()
                    .push((project.into(), path.into(), bytes.to_vec()));
                Ok(path.into())
            }
            fn file(&self, _: &str, path: &str) -> Result<FileBytes, FileError> {
                Err(FileError::NotFound(path.into()))
            }
            fn mkdir(&self, _: &str, _: &str) -> Result<Vec<String>, WriteError> {
                unreachable!()
            }
            fn move_to(&self, _: &str, _: &str, _: &str, _: bool) -> Result<Moved, WriteError> {
                unreachable!()
            }
            fn delete(&self, _: &str, _: &str) -> Result<(), WriteError> {
                unreachable!()
            }
        }

        fn opened(
            cx: &mut TestAppContext,
            pixels: (u32, u32),
        ) -> (gpui::Entity<DriveView>, &mut VisualTestContext) {
            opened_with(
                cx,
                Arc::new(Picture {
                    pixels,
                    ..Picture::default()
                }),
                "shot.png",
            )
        }

        fn opened_with<'a>(
            cx: &'a mut TestAppContext,
            backend: Arc<dyn Backend>,
            path: &str,
        ) -> (gpui::Entity<DriveView>, &'a mut VisualTestContext) {
            cx.update(ktrlr_shell::init);
            let props = json!({ "project": "local/drive/demo", "path": path });
            let (view, cx) =
                cx.add_window_view(|window, cx| DriveView::new(backend, &props, window, cx));
            cx.run_until_parked();
            // Two frames: the first measures the pane, the second fits the image to it.
            for _ in 0..2 {
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.run_until_parked();
            }
            (view, cx)
        }

        /// Presses at `from`, moves to `to` and releases, all relative to the image's top-left corner as laid out.
        /// Answers the drawing box's window bounds seen mid-drag and the region the composer opened for.
        fn drag(
            view: &gpui::Entity<DriveView>,
            cx: &mut VisualTestContext,
            from: (f32, f32),
            to: (f32, f32),
        ) -> (gpui::Bounds<Pixels>, Option<Region>) {
            let image = cx
                .debug_bounds("drive-picture-image")
                .expect("the image is laid out");
            let at = |p: (f32, f32)| -> Point<Pixels> { image.origin + point(px(p.0), px(p.1)) };
            cx.simulate_mouse_move(at(from), None, Modifiers::none());
            cx.simulate_mouse_down(at(from), MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(at(to), Some(MouseButton::Left), Modifiers::none());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let box_ = cx
                .debug_bounds("drive-picture-drawing")
                .expect("a box is drawn while dragging");
            cx.simulate_mouse_up(at(to), MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            let region = view.read_with(cx, |v, _| {
                v.comments.composer.as_ref().and_then(|c| c.region())
            });
            (box_, region)
        }

        fn near(a: gpui::Bounds<Pixels>, origin: Point<Pixels>, x: f32, y: f32, w: f32, h: f32) {
            let got = (
                f32::from(a.origin.x - origin.x),
                f32::from(a.origin.y - origin.y),
                f32::from(a.size.width),
                f32::from(a.size.height),
            );
            let close = |p: f32, q: f32| (p - q).abs() < 1.0;
            assert!(
                close(got.0, x) && close(got.1, y) && close(got.2, w) && close(got.3, h),
                "the box is at {got:?}, the pointer drew ({x}, {y}, {w}, {h})"
            );
        }

        /// t-wbccoq2b: a drag drew a thin bar at the image's top instead of the box under the pointer.
        #[gpui::test]
        fn a_drag_draws_the_box_under_the_pointer_and_opens_the_composer_for_its_pixels(
            cx: &mut TestAppContext,
        ) {
            let (view, cx) = opened(cx, (400, 300));
            let image = cx.debug_bounds("drive-picture-image").unwrap();
            assert_eq!(
                (f32::from(image.size.width), f32::from(image.size.height)),
                (400.0, 300.0),
                "a small image shows at its own size"
            );
            let (box_, region) = drag(&view, cx, (40.0, 60.0), (140.0, 210.0));
            near(box_, image.origin, 40.0, 60.0, 100.0, 150.0);
            assert_eq!(
                region,
                Some(Region {
                    x: 40,
                    y: 60,
                    w: 100,
                    h: 150
                })
            );
        }

        #[gpui::test]
        fn a_scaled_down_image_keeps_the_region_in_its_own_pixels(cx: &mut TestAppContext) {
            let (view, cx) = opened(cx, (8000, 6000));
            let image = cx.debug_bounds("drive-picture-image").unwrap();
            let scale = 8000.0 / f32::from(image.size.width);
            assert!(scale > 2.0, "the image is fitted to the pane, at 1/{scale}");
            let (box_, region) = drag(&view, cx, (20.0, 30.0), (120.0, 90.0));
            near(box_, image.origin, 20.0, 30.0, 100.0, 60.0);
            let region = region.expect("the composer opens for the box");
            let want = |v: f32| (v * scale) as i64;
            for (got, w) in [
                (region.x, 20.0),
                (region.y, 30.0),
                (region.w, 100.0),
                (region.h, 60.0),
            ] {
                assert!(
                    (i64::from(got) - want(w)).abs() <= 1 + scale as i64,
                    "{region:?} at scale {scale}"
                );
            }
        }

        #[gpui::test]
        fn a_scrolled_image_draws_where_the_pointer_is(cx: &mut TestAppContext) {
            let (view, cx) = opened(cx, (800, 6000));
            view.update(cx, |v, _| {
                v.marking.scroll.set_offset(point(px(0.0), px(-1000.0)))
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
            let image = cx.debug_bounds("drive-picture-image").unwrap();
            assert!(
                f32::from(image.origin.y) < -900.0,
                "the image scrolled up: {image:?}"
            );
            let (top, bottom) = (1100.0, 1250.0);
            let (box_, region) = drag(&view, cx, (50.0, top), (250.0, bottom));
            near(box_, image.origin, 50.0, top, 200.0, bottom - top);
            let shown = f32::from(image.size.width);
            let scale = 800.0 / shown;
            let region = region.expect("the composer opens for the box");
            assert!(
                (region.y as f32 - top * scale).abs() <= 1.0 + scale,
                "{region:?}"
            );
        }

        /// Cmd+V after a click on the image: the click gives the reader the keyboard, and the clipboard's image is
        /// written beside the shown one and opened.
        #[gpui::test]
        fn a_pasted_screenshot_lands_beside_the_shown_image(cx: &mut TestAppContext) {
            use ktrlr_shell::action::ShellAction;
            let picture = Arc::new(Picture {
                pixels: (400, 300),
                ..Picture::default()
            });
            let (view, cx) = opened_with(cx, picture.clone(), "shots/shot.png");
            cx.update(|_, cx| {
                cx.bind_keys([gpui::KeyBinding::new(
                    "cmd-v",
                    ShellAction::new("terminal.paste"),
                    None,
                )])
            });
            let image = cx
                .debug_bounds("drive-picture-image")
                .expect("the image is laid out");
            cx.simulate_click(image.center(), Modifiers::none());
            view.update_in(cx, |v, window, cx| {
                assert!(
                    v.focus.contains_focused(window, cx) || v.focus.is_focused(window),
                    "a click on the image gives the reader the keyboard"
                )
            });

            let png = b"\x89PNG\r\n\x1a\nfake".to_vec();
            cx.write_to_clipboard(gpui::ClipboardItem::new_image(&gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                png.clone(),
            )));
            cx.simulate_keystrokes("cmd-v");
            cx.run_until_parked();
            let uploads = picture.uploads.lock().unwrap().clone();
            assert_eq!(uploads.len(), 1, "one file is written: {uploads:?}");
            let (project, path, bytes) = &uploads[0];
            assert_eq!(project, "local/drive/demo");
            assert!(
                path.starts_with("shots/screenshot-") && path.ends_with(".png"),
                "{path}"
            );
            assert_eq!(bytes, &png, "a PNG is stored as it is");
            view.read_with(cx, |v, _| {
                assert_eq!(
                    v.path.as_deref(),
                    Some(path.as_str()),
                    "the pasted file opens"
                )
            });
        }
    }

    #[test]
    fn an_image_fits_the_pane_width_and_never_grows_past_its_pixels() {
        assert_eq!(fit((2000, 1000), 500.0), (500.0, 250.0));
        assert_eq!(fit((300, 200), 500.0), (300.0, 200.0));
        assert_eq!(fit((300, 200), 0.0), (1.0, 200.0 / 300.0));
    }
}
