//! Pixels of a Drive image for region comments: its size, a crop of one region, and a copy with every region drawn
//! as a numbered box. Regions are in the image's own pixels, never in a view's scaled ones, so a crop does not depend
//! on how large the reader showed the image.

use std::io::Cursor;
use std::path::Path;

use image::{DynamicImage, ImageFormat, ImageReader, Rgba, RgbaImage};

use super::{DriveError, io_error};

/// A rectangle in an image's own pixels: `x`, `y` from its top-left corner, `w` and `h` at least 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    /// True when the rectangle is not empty and lies inside an image of `width` by `height`.
    pub fn fits(&self, width: u32, height: u32) -> bool {
        self.w > 0 && self.h > 0 && self.x.checked_add(self.w).is_some_and(|r| r <= width) && self.y.checked_add(self.h).is_some_and(|b| b <= height)
    }
}

/// The image's width and height in pixels, from its header only.
pub fn size(full: &Path) -> Result<(u32, u32), DriveError> {
    let reader = ImageReader::open(full).map_err(|e| io_error(full, e))?.with_guessed_format().map_err(|e| io_error(full, e))?;
    reader.into_dimensions().map_err(|e| unreadable(full, e))
}

/// The pixels of `rect` from the image at `full`, as PNG.
pub fn crop(full: &Path, rect: Rect) -> Result<Vec<u8>, DriveError> {
    let image = decode(full)?;
    if !rect.fits(image.width(), image.height()) {
        return Err(outside(rect, image.width(), image.height()));
    }
    encode(&image.crop_imm(rect.x, rect.y, rect.w, rect.h), full)
}

/// The image at `full` with each rect outlined, numbered from 1 in the order given, as PNG. A rect outside the image
/// is drawn where it overlaps.
pub fn marked(full: &Path, rects: &[Rect]) -> Result<Vec<u8>, DriveError> {
    let mut image = decode(full)?.to_rgba8();
    // Thick enough to read on a Retina screenshot, thin enough not to hide a small mark.
    let stroke = (image.width().max(image.height()) / 400).clamp(2, 8);
    for (index, rect) in rects.iter().enumerate() {
        outline(&mut image, *rect, stroke, MARK);
        label(&mut image, *rect, index + 1, stroke);
    }
    encode(&DynamicImage::ImageRgba8(image), full)
}

/// A strong red that reads on light and dark screenshots. It is drawn into a file for an agent, not on screen.
const MARK: Rgba<u8> = Rgba([230, 40, 60, 255]);
const INK: Rgba<u8> = Rgba([255, 255, 255, 255]);

fn decode(full: &Path) -> Result<DynamicImage, DriveError> {
    let reader = ImageReader::open(full).map_err(|e| io_error(full, e))?.with_guessed_format().map_err(|e| io_error(full, e))?;
    reader.decode().map_err(|e| unreadable(full, e))
}

fn encode(image: &DynamicImage, full: &Path) -> Result<Vec<u8>, DriveError> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).map_err(|e| unreadable(full, e))?;
    Ok(out.into_inner())
}

fn unreadable(full: &Path, e: image::ImageError) -> DriveError {
    DriveError::Invalid(format!("{} is not an image this build reads: {e}", full.display()))
}

fn outside(rect: Rect, width: u32, height: u32) -> DriveError {
    DriveError::Invalid(format!("the region {}x{} at {},{} is not inside the {width}x{height} image", rect.w, rect.h, rect.x, rect.y))
}

fn fill(image: &mut RgbaImage, x: i64, y: i64, w: i64, h: i64, color: Rgba<u8>) {
    let (width, height) = (image.width() as i64, image.height() as i64);
    for py in y.max(0)..(y + h).min(height) {
        for px in x.max(0)..(x + w).min(width) {
            image.put_pixel(px as u32, py as u32, color);
        }
    }
}

fn outline(image: &mut RgbaImage, rect: Rect, stroke: u32, color: Rgba<u8>) {
    let (x, y, w, h, s) = (rect.x as i64, rect.y as i64, rect.w as i64, rect.h as i64, stroke as i64);
    fill(image, x - s, y - s, w + 2 * s, s, color);
    fill(image, x - s, y + h, w + 2 * s, s, color);
    fill(image, x - s, y, s, h, color);
    fill(image, x + w, y, s, h, color);
}

/// The mark's number in a filled tag on its top-left corner, above the box when there is room.
fn label(image: &mut RgbaImage, rect: Rect, number: usize, stroke: u32) {
    let digits: Vec<usize> = number.to_string().bytes().map(|b| (b - b'0') as usize).collect();
    let scale = (stroke * 2) as i64;
    let pad = scale;
    let glyph_w = 3 * scale;
    let tag_w = digits.len() as i64 * (glyph_w + scale) - scale + 2 * pad;
    let tag_h = 5 * scale + 2 * pad;
    let x = rect.x as i64 - stroke as i64;
    let above = rect.y as i64 - stroke as i64 - tag_h;
    let y = if above >= 0 { above } else { rect.y as i64 };
    fill(image, x, y, tag_w, tag_h, MARK);
    for (i, digit) in digits.iter().enumerate() {
        let left = x + pad + i as i64 * (glyph_w + scale);
        for (row, bits) in DIGITS[*digit].iter().enumerate() {
            for col in 0..3 {
                if bits & (0b100 >> col) != 0 {
                    fill(image, left + col * scale, y + pad + row as i64 * scale, scale, scale, INK);
                }
            }
        }
    }
}

/// 3x5 digits, one row per entry, the high bit on the left.
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pixel a different colour, so a crop that is off by one pixel fails.
    fn gradient(path: &Path, width: u32, height: u32) {
        let image = RgbaImage::from_fn(width, height, |x, y| Rgba([x as u8, y as u8, (x * 7 + y * 13) as u8, 255]));
        image.save(path).unwrap();
    }

    #[test]
    fn a_crop_is_the_region_s_own_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot.png");
        gradient(&png, 120, 80);
        assert_eq!(size(&png).unwrap(), (120, 80));
        let rect = Rect { x: 30, y: 10, w: 40, h: 25 };
        let cropped = image::load_from_memory(&crop(&png, rect).unwrap()).unwrap().to_rgba8();
        let source = image::open(&png).unwrap().to_rgba8();
        assert_eq!(cropped.dimensions(), (40, 25));
        for (x, y, pixel) in cropped.enumerate_pixels() {
            assert_eq!(pixel, source.get_pixel(rect.x + x, rect.y + y));
        }
    }

    #[test]
    fn a_region_outside_the_image_or_empty_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot.png");
        gradient(&png, 20, 10);
        for rect in [Rect { x: 15, y: 0, w: 6, h: 5 }, Rect { x: 0, y: 8, w: 5, h: 3 }, Rect { x: 0, y: 0, w: 0, h: 5 }, Rect { x: u32::MAX, y: 0, w: 2, h: 2 }] {
            assert!(matches!(crop(&png, rect), Err(DriveError::Invalid(_))), "{rect:?}");
        }
        assert!(crop(&png, Rect { x: 0, y: 0, w: 20, h: 10 }).is_ok());
    }

    #[test]
    fn the_marked_copy_keeps_the_size_and_draws_each_box() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot.png");
        gradient(&png, 200, 100);
        let rects = [Rect { x: 50, y: 40, w: 30, h: 20 }, Rect { x: 0, y: 0, w: 10, h: 10 }];
        let marked = image::load_from_memory(&marked(&png, &rects).unwrap()).unwrap().to_rgba8();
        assert_eq!(marked.dimensions(), (200, 100));
        assert_eq!(*marked.get_pixel(65, 61), MARK, "the bottom edge of the first box");
        assert_eq!(*marked.get_pixel(65, 50), *image::open(&png).unwrap().to_rgba8().get_pixel(65, 50), "inside a box is untouched");
    }

    #[test]
    fn a_file_that_is_not_an_image_is_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("fake.png");
        std::fs::write(&fake, "not a png").unwrap();
        assert!(matches!(size(&fake), Err(DriveError::Invalid(_))));
        assert!(matches!(crop(&fake, Rect { x: 0, y: 0, w: 1, h: 1 }), Err(DriveError::Invalid(_))));
    }
}
