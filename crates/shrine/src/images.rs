//! Avatar and profile banner uploads: decode, crop to the player's chosen frame, scale and re-encode.
//!
//! Re-encoding rather than storing the upload keeps what clients download small and in a shape
//! they expect: stable and lazer both centre-crop a non-square avatar themselves, which cut heads
//! off, and a phone photo can be several megabytes.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs::jpeg::JpegEncoder, imageops::FilterType};
use tokio::sync::Semaphore;

/// Upload size limit for either kind of image.
pub const MAX_UPLOAD: usize = 5 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Avatar,
    Banner,
}

impl Kind {
    /// Output size: the square osu! avatar size, and the osu! website's profile cover size.
    fn size(self) -> (u32, u32) {
        match self {
            Kind::Avatar => (256, 256),
            Kind::Banner => (2400, 640),
        }
    }
}

/// The part of the (orientation-corrected) source image the player framed, in source pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

pub struct Encoded {
    pub bytes: Vec<u8>,
    /// `png` or `jpg`.
    pub ext: &'static str,
}

/// One decode at a time: a large photo takes ~100 MiB while decoding, which a 1 GiB VPS can
/// afford once but not for several concurrent uploads.
static DECODE: Semaphore = Semaphore::const_new(1);

/// `{web base}/banners/{id}?{mtime}` when the player has a banner. Like avatars, the version
/// changes the URL on every upload because lazer caches textures by URL for the session.
pub fn banner_url(config: &crate::config::Config, id: i64) -> Option<String> {
    let modified = std::fs::metadata(config.data_path(format!("banners/{id}.jpg"))).ok()?.modified().ok()?;
    let version = modified.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Some(format!("{}/banners/{id}?{version}", crate::web::base_url(config)))
}

pub async fn process(bytes: bytes::Bytes, crop: Option<Crop>, kind: Kind) -> Result<Encoded, &'static str> {
    let _permit = DECODE.acquire().await.map_err(|_| "The server is shutting down.")?;
    tokio::task::spawn_blocking(move || process_blocking(&bytes, crop, kind)).await.map_err(|_| "Could not process that image.")?
}

fn process_blocking(bytes: &[u8], crop: Option<Crop>, kind: Kind) -> Result<Encoded, &'static str> {
    const UNSUPPORTED: &str = "Only PNG, JPEG and WebP images are accepted.";
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|_| UNSUPPORTED)?;
    if !matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)) {
        return Err(UNSUPPORTED);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(6000);
    limits.max_image_height = Some(6000);
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| "That image is damaged or larger than 6000×6000 pixels.")?;
    // Browsers show photos upright using their EXIF orientation, and the crop frame was chosen
    // on that upright picture.
    let orientation = decoder.orientation().map_err(|_| "That image is damaged.")?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| "That image is damaged or larger than 6000×6000 pixels.")?;
    image.apply_orientation(orientation);

    let (out_w, out_h) = kind.size();
    let frame = fit_crop(image.width(), image.height(), crop, out_w, out_h);
    let framed = image.crop_imm(frame.x, frame.y, frame.w, frame.h);
    // Never enlarge a banner: a small picture stretched to 2400 px only gets blurrier and bigger.
    // Avatars are always 256×256 because clients lay them out at that size.
    let (w, h) = if kind == Kind::Banner && frame.w < out_w { (frame.w, (frame.w * out_h / out_w).max(1)) } else { (out_w, out_h) };
    let scaled = framed.resize_exact(w, h, FilterType::CatmullRom);

    let mut out = Vec::new();
    if kind == Kind::Avatar && scaled.color().has_alpha() {
        scaled.to_rgba8().write_to(&mut Cursor::new(&mut out), ImageFormat::Png).map_err(|_| "Could not save that image.")?;
        Ok(Encoded { bytes: out, ext: "png" })
    } else {
        scaled.to_rgb8().write_with_encoder(JpegEncoder::new_with_quality(&mut out, 88)).map_err(|_| "Could not save that image.")?;
        Ok(Encoded { bytes: out, ext: "jpg" })
    }
}

/// The largest frame of the output's aspect ratio inside the player's crop (clamped to the
/// image), centred on it; without a crop, the centre of the whole image.
fn fit_crop(img_w: u32, img_h: u32, crop: Option<Crop>, out_w: u32, out_h: u32) -> Crop {
    let area = crop
        .map(|c| {
            let x = c.x.min(img_w - 1);
            let y = c.y.min(img_h - 1);
            Crop { x, y, w: c.w.clamp(1, img_w - x), h: c.h.clamp(1, img_h - y) }
        })
        .unwrap_or(Crop { x: 0, y: 0, w: img_w, h: img_h });
    let (aw, ah) = (u64::from(area.w), u64::from(area.h));
    let (w, h) = if aw * u64::from(out_h) > ah * u64::from(out_w) {
        ((ah * u64::from(out_w) / u64::from(out_h)).max(1), ah)
    } else {
        (aw, (aw * u64::from(out_h) / u64::from(out_w)).max(1))
    };
    let (w, h) = (w as u32, h as u32);
    Crop { x: area.x + (area.w - w) / 2, y: area.y + (area.h - h) / 2, w, h }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, alpha: bool) -> bytes::Bytes {
        let image = if alpha {
            DynamicImage::ImageRgba8(image::RgbaImage::from_fn(w, h, |x, _| image::Rgba([(x % 256) as u8, 0, 0, 128])))
        } else {
            DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, 0])))
        };
        let mut out = Vec::new();
        image.write_to(&mut Cursor::new(&mut out), ImageFormat::Png).unwrap();
        out.into()
    }

    fn dimensions(encoded: &Encoded) -> (u32, u32) {
        let image = image::load_from_memory(&encoded.bytes).unwrap();
        (image.width(), image.height())
    }

    #[test]
    fn crops_keep_the_output_aspect_inside_the_image() {
        // Portrait photo, no crop: centred square.
        assert_eq!(fit_crop(840, 1200, None, 256, 256), Crop { x: 0, y: 180, w: 840, h: 840 });
        // A player's square crop is used as is.
        assert_eq!(fit_crop(840, 1200, Some(Crop { x: 100, y: 0, w: 600, h: 600 }), 256, 256), Crop { x: 100, y: 0, w: 600, h: 600 });
        // A crop hanging off the image is clamped to 340×300, then narrowed to a centred square.
        assert_eq!(fit_crop(840, 1200, Some(Crop { x: 500, y: 900, w: 600, h: 600 }), 256, 256), Crop { x: 520, y: 900, w: 300, h: 300 });
        // Banner frame out of a square picture.
        assert_eq!(fit_crop(1000, 1000, None, 2400, 640), Crop { x: 0, y: 367, w: 1000, h: 266 });
    }

    #[tokio::test]
    async fn uploads_are_reencoded_to_client_sizes() {
        let avatar = process(png(840, 1200, false), None, Kind::Avatar).await.unwrap();
        assert_eq!((avatar.ext, dimensions(&avatar)), ("jpg", (256, 256)));
        let transparent = process(png(300, 300, true), None, Kind::Avatar).await.unwrap();
        assert_eq!((transparent.ext, dimensions(&transparent)), ("png", (256, 256)));
        let banner = process(png(3000, 1000, false), Some(Crop { x: 0, y: 0, w: 3000, h: 800 }), Kind::Banner).await.unwrap();
        assert_eq!((banner.ext, dimensions(&banner)), ("jpg", (2400, 640)));
        let small_banner = process(png(1200, 900, false), None, Kind::Banner).await.unwrap();
        assert_eq!(dimensions(&small_banner), (1200, 320), "never enlarged");
        assert!(process(bytes::Bytes::from_static(b"GIF89a....."), None, Kind::Avatar).await.is_err());
    }
}
