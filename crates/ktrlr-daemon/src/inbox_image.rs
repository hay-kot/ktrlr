//! The image of a posted card: what the caller sent, checked by its bytes.

use std::io::Cursor;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use image::{ImageFormat, ImageReader};
use ktrlr_ops::core::inbox::MAX_POST_IMAGE;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// The longest side a card's image has: every app that shows the card decodes it.
const MAX_SIDE: u32 = 8192;

#[derive(Debug)]
pub(crate) struct CardImage {
    pub media_type: &'static str,
    pub bytes: Vec<u8>,
}

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

/// Takes the bytes out of a posted image's `data` and leaves what the card shows of them: the type and size the file itself says, and a
/// digest, so the same key with another picture is a change.
pub(crate) fn read(data: &mut Map<String, Value>) -> Result<CardImage, RpcError> {
    let text = data.remove("base64").and_then(|value| value.as_str().map(str::to_owned)).unwrap_or_default();
    let bytes = STANDARD.decode(text.trim()).map_err(|e| invalid(format!("data.base64 is not base64: {e}")))?;
    if bytes.len() > MAX_POST_IMAGE {
        return Err(invalid(format!("the image is {} KiB; the limit is {} MiB", bytes.len().div_ceil(1024), MAX_POST_IMAGE >> 20)));
    }
    let reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format().map_err(|e| invalid(format!("cannot read the image: {e}")))?;
    let media_type = match reader.format() {
        Some(ImageFormat::Png) => "image/png",
        Some(ImageFormat::Jpeg) => "image/jpeg",
        Some(ImageFormat::Gif) => "image/gif",
        Some(ImageFormat::WebP) => "image/webp",
        _ => return Err(invalid("the image is a PNG, JPEG, GIF or WebP")),
    };
    let (width, height) = reader.into_dimensions().map_err(|e| invalid(format!("cannot read the image: {e}")))?;
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(invalid(format!("the image is {width} x {height}; each side is 1 to {MAX_SIDE} pixels")));
    }
    let digest: String = Sha256::digest(&bytes).iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    for (key, value) in [("media_type", json!(media_type)), ("width", json!(width)), ("height", json!(height)), ("size", json!(bytes.len())), ("digest", json!(digest))] {
        data.insert(key.to_owned(), value);
    }
    Ok(CardImage { media_type, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbaImage::new(width, height).write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    fn posted(bytes: &[u8]) -> Map<String, Value> {
        json!({ "base64": STANDARD.encode(bytes), "alt": "A graph" }).as_object().unwrap().clone()
    }

    #[test]
    fn an_image_says_its_own_type_and_size() {
        let bytes = png(4, 3);
        let mut data = posted(&bytes);
        let image = read(&mut data).unwrap();
        assert_eq!((image.media_type, &image.bytes), ("image/png", &bytes));
        assert_eq!((data["media_type"].as_str(), data["width"].as_u64(), data["height"].as_u64(), data["alt"].as_str()), (Some("image/png"), Some(4), Some(3), Some("A graph")));
        assert!(!data.contains_key("base64"), "the card's data never carries the bytes");
        let mut other = posted(&png(4, 4));
        read(&mut other).unwrap();
        assert_ne!(data["digest"], other["digest"]);
    }

    #[test]
    fn what_is_no_image_is_refused() {
        assert!(read(&mut posted(b"<svg/>")).unwrap_err().message.contains("PNG"));
        assert!(read(&mut json!({"base64": "not base64!"}).as_object().unwrap().clone()).unwrap_err().message.contains("base64"));
        assert!(read(&mut posted(&png(4, 3)[..20])).is_err(), "a cut file");
        assert!(read(&mut posted(&png(MAX_SIDE + 1, 1))).unwrap_err().message.contains("8192"));
        assert!(read(&mut posted(&vec![0; MAX_POST_IMAGE + 1])).unwrap_err().message.contains("2 MiB"));
    }
}
