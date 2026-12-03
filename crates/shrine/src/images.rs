//! Avatar and profile banner uploads: decode, crop to the player's chosen frame, scale and re-encode.
//!
//! Re-encoding rather than storing the upload keeps what clients download small and in a shape
//! they expect: stable and lazer both centre-crop a non-square avatar themselves, which cut heads
//! off, and a phone photo can be several megabytes.
//!
//! Files, in the data directory:
//! - `avatars/<id>.webp`: lazer and the website (both decode WebP; about half a JPEG's size).
//! - `avatars/<id>.jpg`, or `.png` when transparent: stable, whose image loader has no WebP.
//! - `banners/<id>.webp`: stable never shows banners, so WebP is the only copy.

use std::io::Cursor;
use std::path::PathBuf;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs::jpeg::JpegEncoder, imageops::FilterType};
use tokio::sync::Semaphore;

use crate::config::Config;
use crate::state::AppState;

/// Upload size limit for either kind of image.
pub const MAX_UPLOAD: usize = 5 * 1024 * 1024;

/// Lossy WebP quality: at 256×256 indistinguishable from the stable JPEG at quality 88, at
/// roughly half its size.
const WEBP_QUALITY: u8 = 80;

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

    fn dir(self) -> &'static str {
        match self {
            Kind::Avatar => "avatars",
            Kind::Banner => "banners",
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

pub struct Processed {
    pub webp: Vec<u8>,
    /// Avatars only: the copy stable downloads, and its extension (`jpg`, or `png` when transparent).
    pub stable: Option<(Vec<u8>, &'static str)>,
}

/// One decode at a time: a large photo takes ~100 MiB while decoding, which a 1 GiB VPS can
/// afford once but not for several concurrent uploads.
static DECODE: Semaphore = Semaphore::const_new(1);

/// `{web base}/banners/{id}.webp?{version}` when the player has a banner. Like avatars, the
/// version changes the URL on every upload because lazer caches textures by URL for the session.
pub fn banner_url(app: &AppState, id: i64) -> Option<String> {
    let version = *app.banner_versions.get(&id)?;
    Some(format!("{}/banners/{id}.webp?{version}", crate::web::base_url(&app.config)))
}

pub async fn process(bytes: bytes::Bytes, crop: Option<Crop>, kind: Kind) -> Result<Processed, &'static str> {
    let _permit = DECODE.acquire().await.map_err(|_| "The server is shutting down.")?;
    tokio::task::spawn_blocking(move || process_blocking(&bytes, crop, kind)).await.map_err(|_| "Could not process that image.")?
}

fn process_blocking(bytes: &[u8], crop: Option<Crop>, kind: Kind) -> Result<Processed, &'static str> {
    const UNSUPPORTED: &str = "Only PNG, JPEG and WebP images are accepted.";
    const SAVE_FAILED: &str = "Could not save that image.";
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
    let alpha = scaled.color().has_alpha();

    let mut webp = Vec::new();
    let mut encoder = image_webp::WebPEncoder::new(&mut webp);
    let mut params = image_webp::EncoderParams::default();
    params.use_lossy = true;
    params.lossy_quality = WEBP_QUALITY;
    encoder.set_params(params);
    let encoded = if alpha {
        encoder.encode(scaled.to_rgba8().as_raw(), w, h, image_webp::ColorType::Rgba8)
    } else {
        encoder.encode(scaled.to_rgb8().as_raw(), w, h, image_webp::ColorType::Rgb8)
    };
    encoded.map_err(|_| SAVE_FAILED)?;

    let stable = match kind {
        Kind::Banner => None,
        Kind::Avatar => {
            let mut out = Vec::new();
            if alpha {
                scaled.to_rgba8().write_to(&mut Cursor::new(&mut out), ImageFormat::Png).map_err(|_| SAVE_FAILED)?;
                Some((out, "png"))
            } else {
                scaled.to_rgb8().write_with_encoder(JpegEncoder::new_with_quality(&mut out, 88)).map_err(|_| SAVE_FAILED)?;
                Some((out, "jpg"))
            }
        }
    };
    Ok(Processed { webp, stable })
}

/// Writes a processed image for player `id` and updates the in-memory version that ends up
/// in its URLs.
pub async fn store(app: &AppState, id: i64, kind: Kind, image: Processed) -> std::io::Result<()> {
    let dir = app.config.data_path(kind.dir());
    // The WebP goes first and the version comes from the last file written, so a client that
    // sees the new version always finds both files.
    write_atomic(dir.join(format!("{id}.webp")), &image.webp).await?;
    if let Some((bytes, ext)) = image.stable {
        write_atomic(dir.join(format!("{id}.{ext}")), &bytes).await?;
        remove(dir.join(format!("{id}.{}", if ext == "png" { "jpg" } else { "png" }))).await?;
    }
    match kind {
        Kind::Avatar => app.refresh_avatar_version(id),
        Kind::Banner => app.refresh_banner_version(id),
    }
    Ok(())
}

/// Deletes every file of player `id`'s avatar or banner.
pub async fn delete(app: &AppState, id: i64, kind: Kind) -> std::io::Result<()> {
    let dir = app.config.data_path(kind.dir());
    for ext in ["webp", "jpg", "png"] {
        remove(dir.join(format!("{id}.{ext}"))).await?;
    }
    match kind {
        Kind::Avatar => app.refresh_avatar_version(id),
        Kind::Banner => app.refresh_banner_version(id),
    }
    Ok(())
}

/// Write then rename, so clients never download a half-written picture.
async fn write_atomic(path: PathBuf, bytes: &[u8]) -> std::io::Result<()> {
    let partial = path.with_extension("part");
    tokio::fs::write(&partial, bytes).await?;
    tokio::fs::rename(&partial, &path).await
}

async fn remove(path: PathBuf) -> std::io::Result<()> {
    match tokio::fs::remove_file(path).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Converts pictures stored before uploads were re-encoded: avatars without a WebP copy (often
/// the raw upload, several megabytes and not square) and JPEG banners. Runs once in the
/// background at startup; after the first run there is nothing left to do.
pub async fn migrate(app: AppState) {
    let mut converted = 0;
    for kind in [Kind::Avatar, Kind::Banner] {
        for (id, path) in legacy_files(&app.config, kind) {
            let result = async {
                let bytes = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
                let image = process(bytes.into(), None, kind).await.map_err(str::to_owned)?;
                store(&app, id, kind, image).await.map_err(|e| e.to_string())?;
                if kind == Kind::Banner {
                    remove(path.clone()).await.map_err(|e| e.to_string())?;
                }
                Ok::<_, String>(())
            }
            .await;
            match result {
                Ok(()) => converted += 1,
                Err(e) => tracing::warn!("could not convert {}: {e}", path.display()),
            }
        }
    }
    if converted > 0 {
        tracing::info!("converted {converted} stored avatars and banners to the current formats");
    }
}

/// `(player id, file)` for every stored picture [`migrate`] still has to convert.
fn legacy_files(config: &Config, kind: Kind) -> Vec<(i64, PathBuf)> {
    let dir = config.data_path(kind.dir());
    let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut files: Vec<(i64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let ext = path.extension()?.to_str()?;
            let wanted = match kind {
                Kind::Avatar => matches!(ext, "png" | "jpg"),
                Kind::Banner => ext == "jpg",
            };
            let id = path.file_stem()?.to_str()?.parse::<i64>().ok()?;
            (wanted && (kind == Kind::Banner || !dir.join(format!("{id}.webp")).exists())).then_some((id, path))
        })
        .collect();
    // Converted once per player; from the PNG if an old upload left both, since that is the
    // file stable was being served.
    files.sort_by_key(|(id, path)| (*id, path.extension().is_none_or(|e| e != "png")));
    files.dedup_by_key(|(id, _)| *id);
    files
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

    fn dimensions(bytes: &[u8], format: ImageFormat) -> (u32, u32) {
        let image = image::load_from_memory_with_format(bytes, format).unwrap();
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
        let (jpg, ext) = avatar.stable.as_ref().unwrap();
        assert_eq!((*ext, dimensions(jpg, ImageFormat::Jpeg)), ("jpg", (256, 256)));
        assert_eq!(dimensions(&avatar.webp, ImageFormat::WebP), (256, 256));
        assert!(avatar.webp.len() < jpg.len(), "the WebP copy is the smaller one");
        let transparent = process(png(300, 300, true), None, Kind::Avatar).await.unwrap();
        assert_eq!(transparent.stable.as_ref().unwrap().1, "png");
        assert!(image::load_from_memory(&transparent.webp).unwrap().color().has_alpha(), "WebP keeps transparency");
        let banner = process(png(3000, 1000, false), Some(Crop { x: 0, y: 0, w: 3000, h: 800 }), Kind::Banner).await.unwrap();
        assert!(banner.stable.is_none(), "stable never shows banners");
        assert_eq!(dimensions(&banner.webp, ImageFormat::WebP), (2400, 640));
        let small_banner = process(png(1200, 900, false), None, Kind::Banner).await.unwrap();
        assert_eq!(dimensions(&small_banner.webp, ImageFormat::WebP), (1200, 320), "never enlarged");
        assert!(process(bytes::Bytes::from_static(b"GIF89a....."), None, Kind::Avatar).await.is_err());
    }

    #[tokio::test]
    async fn stored_pictures_from_before_reencoding_are_converted() {
        let dir = std::env::temp_dir().join(format!("shrine-test-image-migration-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::example();
        config.data_dir = dir.clone();
        let app = crate::state::App::new(config).await.unwrap();
        // A raw upload (tall, PNG), an already converted avatar, and a JPEG banner.
        std::fs::write(dir.join("avatars/2.png"), png(840, 1200, false)).unwrap();
        let done = process(png(300, 300, false), None, Kind::Avatar).await.unwrap();
        store(&app, 3, Kind::Avatar, done).await.unwrap();
        let converted_at = std::fs::metadata(dir.join("avatars/3.webp")).unwrap().modified().unwrap();
        let mut jpg = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(1200, 320)).write_to(&mut Cursor::new(&mut jpg), ImageFormat::Jpeg).unwrap();
        std::fs::write(dir.join("banners/2.jpg"), jpg).unwrap();

        migrate(app.clone()).await;

        assert_eq!(dimensions(&std::fs::read(dir.join("avatars/2.webp")).unwrap(), ImageFormat::WebP), (256, 256));
        assert_eq!(dimensions(&std::fs::read(dir.join("avatars/2.jpg")).unwrap(), ImageFormat::Jpeg), (256, 256));
        assert!(!dir.join("avatars/2.png").exists(), "the opaque raw PNG is replaced by the stable JPEG");
        assert_eq!(
            std::fs::metadata(dir.join("avatars/3.webp")).unwrap().modified().unwrap(),
            converted_at,
            "converted avatars are left alone"
        );
        assert!(dir.join("banners/2.webp").exists() && !dir.join("banners/2.jpg").exists());
        assert!(banner_url(&app, 2).is_some() && app.avatar_version(2) > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
