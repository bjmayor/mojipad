//! Pictures for the AI chat: whatever was pasted (a screenshot, a copied
//! image, an image file), made small enough to send.

use std::io::Cursor;

use base64::Engine as _;
use image::{DynamicImage, GenericImageView as _, ImageFormat, imageops::FilterType};

/// The longest side sent; larger pictures are scaled down (models scale
/// them down anyway, and the request stays small).
pub const MAX_SIDE: u32 = 1568;
/// A PNG over this size is sent as JPEG instead (photos).
const PNG_BUDGET: usize = 1_200_000;
/// Files read for pasting are at most this big.
pub const MAX_FILE: u64 = 40 << 20;

/// A picture ready to send.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    /// "image/png" or "image/jpeg".
    pub mime: &'static str,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl Picture {
    pub fn base64(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(&self.bytes)
    }
}

/// Decode any common format, scale down to `MAX_SIDE`, and encode as PNG
/// (or JPEG when the PNG would be large).
pub fn prepare(bytes: &[u8]) -> Result<Picture, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let img = shrink(img);
    let (width, height) = img.dimensions();
    let mut png = Vec::new();
    img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).map_err(|e| e.to_string())?;
    if png.len() <= PNG_BUDGET {
        return Ok(Picture { mime: "image/png", bytes: png, width, height });
    }
    // JPEG has no transparency: put it on white.
    let rgba = img.to_rgba8();
    let mut rgb = image::RgbImage::new(width, height);
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = p[3] as u32;
        let mix = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([mix(p[0]), mix(p[1]), mix(p[2])]));
    }
    let mut jpg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 85).encode_image(&rgb).map_err(|e| e.to_string())?;
    Ok(Picture { mime: "image/jpeg", bytes: jpg, width, height })
}

fn shrink(img: DynamicImage) -> DynamicImage {
    let (w, h) = img.dimensions();
    if w.max(h) <= MAX_SIDE {
        return img;
    }
    img.resize(MAX_SIDE, MAX_SIDE, FilterType::Triangle)
}

/// Whether a file name looks like a picture we can send.
pub fn is_picture_name(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(w: u32, h: u32, fmt: ImageFormat, noisy: bool) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| {
            if noisy {
                let v = (x.wrapping_mul(2654435761) ^ y.wrapping_mul(40503)).to_le_bytes();
                image::Rgba([v[0], v[1], v[2], 255])
            } else {
                image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
            }
        });
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img).write_to(&mut Cursor::new(&mut out), fmt).unwrap();
        out
    }

    #[test]
    fn small_pictures_stay_png() {
        let p = prepare(&encoded(300, 200, ImageFormat::Png, false)).unwrap();
        assert_eq!((p.mime, p.width, p.height), ("image/png", 300, 200));
        let t = prepare(&encoded(40, 30, ImageFormat::Tiff, false)).unwrap();
        assert_eq!((t.width, t.height), (40, 30));
    }

    #[test]
    fn big_pictures_shrink_and_photos_become_jpeg() {
        let p = prepare(&encoded(3000, 2000, ImageFormat::Png, true)).unwrap();
        assert_eq!((p.width, p.height), (1568, 1045));
        assert_eq!(p.mime, "image/jpeg");
        assert!(p.bytes.len() < 2_000_000, "{}", p.bytes.len());
        assert!(prepare(b"not a picture").is_err());
    }

    #[test]
    fn picture_names() {
        assert!(is_picture_name("Screen Shot.PNG") && is_picture_name("a.jpeg"));
        assert!(!is_picture_name("notes.txt") && !is_picture_name("png"));
    }
}
