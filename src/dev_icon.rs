//! A dev build's app icon: Ktrlr's icon tinted amber with an amber band along its bottom, so a dev
//! window reads apart from the installed app in the Dock and the app switcher (t-tbho00ml). A dev
//! binary has no bundle, so without this macOS shows a generic program icon.

const ICON: &[u8] = include_bytes!("../assets/icons/ktrlr.png");
const AMBER: [u8; 3] = [0xe5, 0xa3, 0x3a];
/// How far each pixel moves toward amber.
const TINT: f32 = 0.45;
/// The band's share of the icon's height, from the bottom.
const BAND: f32 = 0.2;

/// The icon as tinted PNG bytes. Transparent pixels stay transparent, so the icon keeps its shape.
pub fn tinted(png: &[u8]) -> Option<Vec<u8>> {
    let mut img = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?.to_rgba8();
    let band_from = (img.height() as f32 * (1.0 - BAND)) as u32;
    for (_, y, px) in img.enumerate_pixels_mut() {
        let t = if y >= band_from { 1.0 } else { TINT };
        for (c, amber) in px.0.iter_mut().zip(AMBER) {
            *c = (*c as f32 * (1.0 - t) + amber as f32 * t).round() as u8;
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// Shows the tinted icon in a dev build. Tinting decodes and encodes the PNG, which took the main thread about
/// 150 ms in an unoptimized build before the window could open, so it runs on a background thread and the icon goes
/// in when it is ready.
#[cfg(target_os = "macos")]
pub fn apply(cx: &mut gpui::App) {
    if crate::build_info::dev().is_none() {
        return;
    }
    let png = cx.background_executor().spawn(async { tinted(ICON) });
    cx.spawn(async move |_| {
        if let Some(png) = png.await {
            set(&png);
        }
    })
    .detach();
}

#[cfg(target_os = "macos")]
fn set(png: &[u8]) {
    use objc2::{AllocAnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;
    let Some(mtm) = MainThreadMarker::new() else { return };
    let data = NSData::with_bytes(png);
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        // SAFETY: on the main thread, as AppKit requires; the image stays alive while AppKit holds it.
        unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dev_icon_keeps_its_shape_and_turns_amber_at_the_bottom() {
        let before = image::load_from_memory(ICON).unwrap().to_rgba8();
        let after = image::load_from_memory(&tinted(ICON).unwrap()).unwrap().to_rgba8();
        assert_eq!(before.dimensions(), after.dimensions());
        assert!(before.pixels().zip(after.pixels()).all(|(a, b)| a.0[3] == b.0[3]), "alpha is unchanged");
        let (w, h) = after.dimensions();
        let bottom = after.get_pixel(w / 2, h - 2);
        if bottom.0[3] > 0 {
            assert_eq!(&bottom.0[..3], &AMBER, "the band is solid amber");
        }
        let changed = before.pixels().zip(after.pixels()).filter(|(a, b)| a.0[3] > 0 && a.0[..3] != b.0[..3]).count();
        assert!(changed > 0, "the icon is tinted");
    }
}
