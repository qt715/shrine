//! `.osr` replay files.
//!
//! stable uploads only the LZMA-compressed frame stream; lazer frames arrive
//! via the spectator hub. Both are stored as complete `.osr` files for lazer
//! downloads, except stable uploads which are kept as raw frame streams
//! (that is what stable's `osu-getreplay.php` wants back).

use std::io::Cursor;
use std::path::Path;

use anyhow::{Context, Result, bail};
use shrine_bancho::{Reader, Writer};

use crate::scores::ScoreRow;

/// .NET `DateTime` ticks at the Unix epoch.
const EPOCH_TICKS: i64 = 621_355_968_000_000_000;

/// Version written into generated replays (a stable build date).
pub const REPLAY_VERSION: i32 = 20250107;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// Absolute time in milliseconds.
    pub time: f64,
    pub x: f32,
    pub y: f32,
    pub buttons: i32,
}

/// Encodes frames as stable's `delta|x|y|keys,` text and compresses it.
pub fn compress_frames(frames: &[Frame]) -> Result<Vec<u8>> {
    let mut text = String::new();
    let mut last = 0i64;
    for f in frames {
        let t = f.time.round() as i64;
        text.push_str(&format!("{}|{}|{}|{},", t - last, f.x, f.y, f.buttons));
        last = t;
    }
    // The RNG seed frame stable appends; 0 is fine for non-mania replays.
    text.push_str("-12345|0|0|0,");
    let mut out = Vec::new();
    let options = lzma_rs::compress::Options { unpacked_size: lzma_rs::compress::UnpackedSize::WriteToHeader(Some(text.len() as u64)) };
    lzma_rs::lzma_compress_with_options(&mut Cursor::new(text.as_bytes()), &mut out, &options)?;
    Ok(out)
}

/// Builds a full `.osr` from a stored score and its compressed frame stream.
pub fn build_osr(score: &ScoreRow, compressed_frames: &[u8]) -> Vec<u8> {
    let mut w = Writer::new();
    let ticks = EPOCH_TICKS + score.created_at * 10_000_000;
    let replay_md5 = crate::crypto::md5_hex(format!("{}{}{}", score.id, score.beatmap_md5, score.username));
    w.u8(score.mode as u8)
        .i32(REPLAY_VERSION)
        .string(&score.beatmap_md5)
        .string(&score.username)
        .string(&replay_md5)
        .u16(score.n300 as u16)
        .u16(score.n100 as u16)
        .u16(score.n50 as u16)
        .u16(score.ngeki as u16)
        .u16(score.nkatu as u16)
        .u16(score.nmiss as u16)
        .i32(score.score.clamp(0, i64::from(i32::MAX)) as i32)
        .u16(score.max_combo as u16)
        .bool(score.perfect)
        .i32(score.mods as i32)
        .string("")
        .i64(ticks)
        .i32(compressed_frames.len() as i32)
        .bytes(compressed_frames)
        .i64(score.id);
    w.into_bytes()
}

/// Extracts the compressed frame stream from an `.osr` file.
pub async fn frames_from_osr(path: &Path) -> Result<Vec<u8>> {
    let data = tokio::fs::read(path).await.with_context(|| format!("reading {}", path.display()))?;
    let mut r = Reader::new(&data);
    r.u8()?;
    r.i32()?;
    for _ in 0..3 {
        r.string()?;
    }
    r.take(6 * 2)?;
    r.i32()?;
    r.u16()?;
    r.u8()?;
    r.i32()?;
    r.string()?;
    r.i64()?;
    let len = r.i32()?;
    if len < 0 {
        bail!("negative replay length");
    }
    Ok(r.take(len as usize)?.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_roundtrip_through_lzma() {
        let frames = [Frame { time: 10.0, x: 256.0, y: 192.0, buttons: 1 }, Frame { time: 26.4, x: 300.5, y: 100.0, buttons: 0 }];
        let compressed = compress_frames(&frames).unwrap();
        let mut out = Vec::new();
        lzma_rs::lzma_decompress(&mut Cursor::new(compressed), &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "10|256|192|1,16|300.5|100|0,-12345|0|0|0,");
    }
}
