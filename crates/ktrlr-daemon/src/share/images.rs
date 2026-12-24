//! The images a guest of a share gets. The host reads each one off the daemon's lock, scales it to fit a frame, and sends it once
//! per link as a `HostMsg::Image`. Everything here runs on the share runtime's blocking pool.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Cursor;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use ::share::wire::HostMsg;
use base64::Engine as _;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageEncoder, ImageReader, Limits, RgbaImage};

use super::Source;

/// The largest image a guest gets, after scaling. With base64 it leaves a frame well under the wire's limit.
pub(crate) const MAX_SHARED_IMAGE: usize = 512 * 1024;

/// What one link may carry of image bytes, before base64.
pub(crate) const MAX_LINK_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// What a share keeps of scaled images for its guests, in bytes of base64. The oldest go first and are scaled again if a guest asks.
const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// The long side an oversized image is scaled to fit, then the one tried when that is still too big.
const EDGES: [u32; 2] = [1280, 640];

/// The most memory decoding one image may take, so a small file that claims huge dimensions does not exhaust the daemon.
const MAX_DECODE_ALLOC: u64 = 256 * 1024 * 1024;

/// The most pixels along one side, and in all, an image may have to be decoded. The header says so before any pixel is read.
const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u64 = 40_000_000;

/// How long one image may take to read and scale before the guest is told it is not available.
const PREPARE_WAIT: Duration = Duration::from_secs(10);

const JPEG_QUALITY: u8 = 80;

pub(crate) const NOT_AVAILABLE: &str = "Image not available";
pub(crate) const TOO_LARGE: &str = "Image not shared: too large";
pub(crate) const LIMIT_REACHED: &str = "Image not shared: this share's image limit is reached";

#[derive(Clone, Copy)]
pub(crate) struct ImageLimits {
    pub per_image: usize,
    pub per_link: usize,
}

impl Default for ImageLimits {
    fn default() -> Self {
        ImageLimits { per_image: MAX_SHARED_IMAGE, per_link: MAX_LINK_IMAGE_BYTES }
    }
}

/// An image as it goes to a guest.
pub(crate) struct Prepared {
    media_type: String,
    data: String,
    /// The image's bytes before base64: what counts against a link's limit.
    raw_len: usize,
}

#[derive(Clone)]
pub(crate) enum Outcome {
    Ready(Arc<Prepared>),
    Skipped(&'static str),
}

/// The scaled copy of each image of one share, made once however many guests ask, and again once its file changed.
#[derive(Default)]
pub(crate) struct ImageCache {
    limits: ImageLimits,
    entries: Mutex<Entries>,
}

#[derive(Default)]
struct Entries {
    by_id: HashMap<String, Entry>,
    order: VecDeque<(String, usize)>,
    bytes: usize,
}

struct Entry {
    version: Option<Version>,
    cell: Arc<OnceLock<Outcome>>,
}

/// A file's size and modification time. A file image's id names its path, so the file can change under it; inline bytes never do.
type Version = (u64, SystemTime);

fn version(source: &Source) -> Option<Version> {
    match source {
        Source::File(path) => std::fs::metadata(path).ok().and_then(|meta| Some((meta.len(), meta.modified().ok()?))),
        Source::Inline { .. } => None,
    }
}

impl Entries {
    /// The cell of image `id` at `version`, the version of the source the caller holds, if it holds one. Another version replaces the copy;
    /// no source takes what is there.
    fn cell(&mut self, id: &str, source: Option<Option<Version>>) -> Arc<OnceLock<Outcome>> {
        let version = source.flatten();
        if let Some(entry) = self.by_id.get(id).filter(|entry| source.is_none() || entry.version == version) {
            return entry.cell.clone();
        }
        if let Some(at) = self.order.iter().position(|(kept, _)| kept == id)
            && let Some((_, size)) = self.order.remove(at)
        {
            self.bytes -= size;
        }
        let cell = Arc::<OnceLock<Outcome>>::default();
        self.by_id.insert(id.to_owned(), Entry { version, cell: cell.clone() });
        cell
    }
}

impl ImageCache {
    #[cfg(test)]
    pub(crate) fn with_limits(limits: ImageLimits) -> ImageCache {
        ImageCache { limits, entries: Mutex::default() }
    }

    /// The image ready to send. Reads and scales on the calling thread, so call it where blocking is fine.
    fn prepare(&self, id: &str, source: Option<Source>) -> Outcome {
        // Off the lock: a slow file system would hold up every image of the share.
        let version = source.as_ref().map(version);
        let cell = crate::lock(&self.entries).cell(id, version);
        let mut made = false;
        let outcome = cell
            .get_or_init(|| {
                made = true;
                match source {
                    Some(source) => prepare_source(&source, self.limits.per_image),
                    None => Outcome::Skipped(NOT_AVAILABLE),
                }
            })
            .clone();
        if made && let Outcome::Ready(prepared) = &outcome {
            self.keep(id, &cell, prepared.data.len());
        }
        outcome
    }

    fn keep(&self, id: &str, cell: &Arc<OnceLock<Outcome>>, size: usize) {
        let mut entries = crate::lock(&self.entries);
        // A newer version can have taken the id while this one was read and scaled.
        if !entries.by_id.get(id).is_some_and(|entry| Arc::ptr_eq(&entry.cell, cell)) {
            return;
        }
        entries.order.push_back((id.to_owned(), size));
        entries.bytes += size;
        while entries.bytes > MAX_CACHE_BYTES && entries.order.len() > 1 {
            let Some((old, size)) = entries.order.pop_front() else { break };
            entries.by_id.remove(&old);
            entries.bytes -= size;
        }
    }
}

fn prepare_source(source: &Source, per_image: usize) -> Outcome {
    let Ok((media_type, data)) = source.read() else { return Outcome::Skipped(NOT_AVAILABLE) };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()) else { return Outcome::Skipped(NOT_AVAILABLE) };
    if bytes.len() <= per_image {
        return Outcome::Ready(Arc::new(Prepared { media_type, data, raw_len: bytes.len() }));
    }
    let Some(decoded) = decode(&bytes) else { return Outcome::Skipped(TOO_LARGE) };
    for edge in EDGES {
        if let Some((media_type, scaled)) = scaled(&decoded, edge)
            && scaled.len() <= per_image
        {
            let data = base64::engine::general_purpose::STANDARD.encode(&scaled);
            return Outcome::Ready(Arc::new(Prepared { media_type: media_type.to_owned(), data, raw_len: scaled.len() }));
        }
    }
    Outcome::Skipped(TOO_LARGE)
}

fn decode(bytes: &[u8]) -> Option<DynamicImage> {
    let (width, height) = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
    if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    reader.limits(limits);
    reader.decode().ok()
}

/// `image` fit within `edge` pixels on its long side, encoded: PNG when a pixel is not opaque, JPEG otherwise.
fn scaled(image: &DynamicImage, edge: u32) -> Option<(&'static str, Vec<u8>)> {
    let resized;
    let image = if image.width().max(image.height()) > edge {
        resized = image.resize(edge, edge, FilterType::Triangle);
        &resized
    } else {
        image
    };
    let mut out = Vec::new();
    if image.color().has_alpha() {
        let rgba = image.to_rgba8();
        if is_translucent(&rgba) {
            PngEncoder::new(&mut out).write_image(rgba.as_raw(), rgba.width(), rgba.height(), image::ExtendedColorType::Rgba8).ok()?;
            return Some(("image/png", out));
        }
    }
    let rgb = image.to_rgb8();
    JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY).write_image(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8).ok()?;
    Some(("image/jpeg", out))
}

fn is_translucent(image: &RgbaImage) -> bool {
    image.pixels().any(|pixel| pixel.0[3] != u8::MAX)
}

/// Reads and scales image `id` off the async threads. One that takes longer than `PREPARE_WAIT` is given up on, so a source that
/// hangs costs the guest that image and nothing else.
pub(crate) async fn prepare(cache: Arc<ImageCache>, id: String, source: Option<Source>) -> Outcome {
    let work = tokio::task::spawn_blocking(move || cache.prepare(&id, source));
    match tokio::time::timeout(PREPARE_WAIT, work).await {
        Ok(Ok(outcome)) => outcome,
        _ => Outcome::Skipped(NOT_AVAILABLE),
    }
}

/// What one link has had of images: each id once, and the bytes so far.
#[derive(Default)]
pub(crate) struct LinkImages {
    sent: HashSet<String>,
    bytes: usize,
}

impl LinkImages {
    /// Marks image `id` as taken up on this link. False when the link had it, so it is prepared once.
    pub(crate) fn claim(&mut self, id: &str) -> bool {
        self.sent.insert(id.to_owned())
    }

    /// The frame that tells the guest of image `id`, from how it was prepared. A frame with a note says why the image is not sent.
    pub(crate) fn finish(&mut self, cache: &ImageCache, id: String, outcome: Outcome) -> HostMsg {
        let note = |note: &str| HostMsg::Image { id: id.clone(), media_type: String::new(), data: String::new(), note: Some(note.to_owned()) };
        match outcome {
            Outcome::Skipped(why) => note(why),
            Outcome::Ready(prepared) if self.bytes + prepared.raw_len > cache.limits.per_link => note(LIMIT_REACHED),
            Outcome::Ready(prepared) => {
                self.bytes += prepared.raw_len;
                HostMsg::Image { id, media_type: prepared.media_type.clone(), data: prepared.data.clone(), note: None }
            }
        }
    }

    #[cfg(test)]
    pub(crate) async fn frame(&mut self, cache: &Arc<ImageCache>, id: String, source: Option<Source>) -> Option<HostMsg> {
        if !self.claim(&id) {
            return None;
        }
        let outcome = prepare(cache.clone(), id.clone(), source).await;
        Some(self.finish(cache, id, outcome))
    }
}

#[cfg(test)]
pub(crate) mod test_images {
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    use super::*;

    /// A PNG of `side` pixels square with noise, so it neither compresses small nor scales to nothing.
    pub(crate) fn noisy_png(side: u32) -> Vec<u8> {
        let image = RgbImage::from_fn(side, side, |x, y| {
            let n = x.wrapping_mul(2654435761).wrapping_add(y.wrapping_mul(40503)).wrapping_mul(2246822519);
            Rgb([(n >> 8) as u8, (n >> 16) as u8, (n >> 24) as u8])
        });
        let mut out = Vec::new();
        PngEncoder::new(&mut out).write_image(image.as_raw(), side, side, image::ExtendedColorType::Rgb8).unwrap();
        out
    }

    pub(crate) fn small_png() -> Vec<u8> {
        let mut out = Vec::new();
        let image = RgbaImage::from_pixel(4, 4, Rgba([10, 20, 30, 255]));
        PngEncoder::new(&mut out).write_image(image.as_raw(), 4, 4, image::ExtendedColorType::Rgba8).unwrap();
        out
    }

    pub(crate) fn inline(media_type: &str, bytes: &[u8]) -> Source {
        Source::Inline { media_type: media_type.to_owned(), data: Arc::from(base64::engine::general_purpose::STANDARD.encode(bytes)) }
    }
}

#[cfg(test)]
mod tests {
    use image::{GenericImageView, Rgba, RgbaImage};

    use super::test_images::*;
    use super::*;

    fn ready(outcome: Outcome) -> Arc<Prepared> {
        match outcome {
            Outcome::Ready(prepared) => prepared,
            Outcome::Skipped(why) => panic!("skipped: {why}"),
        }
    }

    fn decoded(prepared: &Prepared) -> DynamicImage {
        image::load_from_memory(&base64::engine::general_purpose::STANDARD.decode(&prepared.data).unwrap()).unwrap()
    }

    #[test]
    fn an_image_within_the_limit_goes_as_it_is() {
        let png = small_png();
        let cache = ImageCache::default();
        let prepared = ready(cache.prepare("a", Some(inline("image/png", &png))));
        assert_eq!((prepared.media_type.as_str(), prepared.raw_len), ("image/png", png.len()));
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(&prepared.data).unwrap(), png);
    }

    #[test]
    fn an_opaque_image_over_the_limit_is_scaled_to_a_jpeg_that_fits() {
        let png = noisy_png(1600);
        assert!(png.len() > MAX_SHARED_IMAGE, "{}", png.len());
        let cache = ImageCache::default();
        let prepared = ready(cache.prepare("big", Some(inline("image/png", &png))));
        assert_eq!(prepared.media_type, "image/jpeg");
        assert!(prepared.raw_len <= MAX_SHARED_IMAGE);
        let (w, h) = decoded(&prepared).dimensions();
        assert!(w.max(h) <= EDGES[0] && w.max(h) >= 640, "{w}x{h}");
    }

    #[test]
    fn an_image_with_alpha_over_the_limit_stays_a_png() {
        let mut image = RgbaImage::from_fn(900, 900, |x, y| {
            let n = x.wrapping_mul(2654435761).wrapping_add(y.wrapping_mul(40503)).wrapping_mul(2246822519);
            Rgba([(n >> 8) as u8, (n >> 16) as u8, (n >> 24) as u8, 255])
        });
        image.put_pixel(0, 0, Rgba([0, 0, 0, 0]));
        let mut png = Vec::new();
        PngEncoder::new(&mut png).write_image(image.as_raw(), 900, 900, image::ExtendedColorType::Rgba8).unwrap();
        assert!(png.len() > MAX_SHARED_IMAGE);
        let cache = ImageCache::default();
        let prepared = match cache.prepare("alpha", Some(inline("image/png", &png))) {
            Outcome::Ready(prepared) => prepared,
            Outcome::Skipped(why) => {
                assert_eq!(why, TOO_LARGE, "noise this dense can stay over the limit even at 640 px");
                return;
            }
        };
        assert_eq!(prepared.media_type, "image/png");
        assert!(prepared.raw_len <= MAX_SHARED_IMAGE);
    }

    #[test]
    fn an_image_that_stays_over_the_limit_after_scaling_is_skipped_as_too_large() {
        let cache = ImageCache::with_limits(ImageLimits { per_image: 2 * 1024, per_link: MAX_LINK_IMAGE_BYTES });
        let outcome = cache.prepare("big", Some(inline("image/png", &noisy_png(800))));
        assert!(matches!(outcome, Outcome::Skipped(TOO_LARGE)));
    }

    #[test]
    fn a_missing_source_or_unreadable_bytes_are_not_available() {
        let cache = ImageCache::default();
        assert!(matches!(cache.prepare("none", None), Outcome::Skipped(NOT_AVAILABLE)));
        let gone = Source::File("/nowhere/at/all.png".into());
        assert!(matches!(cache.prepare("gone", Some(gone)), Outcome::Skipped(NOT_AVAILABLE)));
        let garbage = vec![7u8; MAX_SHARED_IMAGE + 1];
        assert!(matches!(cache.prepare("junk", Some(inline("image/png", &garbage))), Outcome::Skipped(TOO_LARGE)));
    }

    #[test]
    fn a_file_that_changed_is_read_again_and_its_old_copy_leaves_the_count() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        let (before, after) = (small_png(), noisy_png(8));
        std::fs::write(&path, &before).unwrap();
        let cache = ImageCache::default();
        let first = ready(cache.prepare("file-1", Some(Source::File(path.clone()))));
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(&first.data).unwrap(), before);
        std::fs::write(&path, &after).unwrap();
        let second = ready(cache.prepare("file-1", Some(Source::File(path.clone()))));
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(&second.data).unwrap(), after);
        assert!(Arc::ptr_eq(&second, &ready(cache.prepare("file-1", Some(Source::File(path))))), "an unchanged file is not read again");
        let entries = crate::lock(&cache.entries);
        assert_eq!((entries.order.len(), entries.bytes), (1, second.data.len()));
    }

    #[test]
    fn a_share_scales_an_image_once_for_all_its_guests() {
        let cache = ImageCache::default();
        let first = ready(cache.prepare("a", Some(inline("image/png", &noisy_png(1500)))));
        let second = ready(cache.prepare("a", None));
        assert!(Arc::ptr_eq(&first, &second), "the second guest got the first one's copy");
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(future)
    }

    #[test]
    fn a_link_gets_an_image_once_and_stops_at_its_byte_limit() {
        block_on(async {
            let png = small_png();
            let cache = Arc::new(ImageCache::with_limits(ImageLimits { per_image: MAX_SHARED_IMAGE, per_link: png.len() * 2 }));
            let mut link = LinkImages::default();
            let source = || Some(inline("image/png", &png));
            assert!(matches!(link.frame(&cache, "a".into(), source()).await, Some(HostMsg::Image { note: None, .. })));
            assert!(link.frame(&cache, "a".into(), source()).await.is_none(), "an image goes once per link");
            assert!(matches!(link.frame(&cache, "b".into(), source()).await, Some(HostMsg::Image { note: None, .. })));
            let Some(HostMsg::Image { note, data, .. }) = link.frame(&cache, "c".into(), source()).await else { panic!("a frame with a note") };
            assert_eq!((note.as_deref(), data.as_str()), (Some(LIMIT_REACHED), ""));
            let mut other = LinkImages::default();
            assert!(matches!(other.frame(&cache, "c".into(), source()).await, Some(HostMsg::Image { note: None, .. })), "another link has its own count");
        });
    }

    #[test]
    fn every_image_frame_fits_the_wire() {
        block_on(async {
            let cache = Arc::new(ImageCache::default());
            let mut link = LinkImages::default();
            for (id, bytes) in [("big", noisy_png(1700)), ("small", small_png())] {
                let Some(frame) = link.frame(&cache, id.into(), Some(inline("image/png", &bytes))).await else { panic!("a frame") };
                assert!(serde_json::to_vec(&frame).unwrap().len() <= ::share::MAX_FRAME as usize);
            }
            let almost = vec![0u8; MAX_SHARED_IMAGE];
            let Some(frame) = link.frame(&cache, "edge".into(), Some(inline("image/png", &almost))).await else { panic!("a frame") };
            assert!(serde_json::to_vec(&frame).unwrap().len() <= ::share::MAX_FRAME as usize);
        });
    }
}
