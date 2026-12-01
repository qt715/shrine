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

/// Version written into replays of stable scores (a stable build date). lazer
/// adds the Classic mod to anything below 30000000, which is right for these.
pub const STABLE_REPLAY_VERSION: i32 = 20250107;

/// `LegacyScoreEncoder.LATEST_VERSION` of current lazer. At or above
/// `FIRST_LAZER_VERSION` (30000000) lazer neither appends Classic nor ignores
/// the trailing `LegacyReplaySoloScoreInfo` block that carries mod settings.
pub const LAZER_REPLAY_VERSION: i32 = 30000019;

/// lazer shifts hit objects of beatmaps older than format v5 by this much
/// (`LegacyBeatmapDecoder.EARLY_VERSION_TIMING_OFFSET`); legacy replays store
/// frames without it, so frames recorded in lazer time must be shifted back.
const EARLY_VERSION_TIMING_OFFSET: f64 = 24.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// Absolute time in milliseconds.
    pub time: f64,
    pub x: f32,
    pub y: f32,
    pub buttons: i32,
}

/// LZMA "alone" stream with the uncompressed size in the header, as osu! writes it.
fn compress(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let options = lzma_rs::compress::Options { unpacked_size: lzma_rs::compress::UnpackedSize::WriteToHeader(Some(text.len() as u64)) };
    lzma_rs::lzma_compress_with_options(&mut Cursor::new(text.as_bytes()), &mut out, &options)?;
    Ok(out)
}

/// Milliseconds to subtract from lazer-recorded frame times for this `.osu` file.
pub async fn lazer_frame_offset(osu_file: &Path) -> f64 {
    let header = tokio::fs::read(osu_file).await.unwrap_or_default();
    let first_line = String::from_utf8_lossy(&header[..header.len().min(64)]).lines().next().unwrap_or_default().to_owned();
    let version =
        first_line.trim_start_matches('\u{feff}').trim().strip_prefix("osu file format v").and_then(|v| v.trim().parse::<u32>().ok());
    match version {
        Some(v) if v < 5 => EARLY_VERSION_TIMING_OFFSET,
        _ => 0.0,
    }
}

/// Encodes frames (minus `time_offset` ms) as stable's `delta|x|y|keys,` text and compresses it.
pub fn compress_frames(frames: &[Frame], time_offset: f64) -> Result<Vec<u8>> {
    let mut text = String::new();
    let mut last = 0i64;
    for f in frames {
        let t = (f.time - time_offset).round() as i64;
        text.push_str(&format!("{}|{}|{}|{},", t - last, f.x, f.y, f.buttons));
        last = t;
    }
    // The RNG seed frame stable appends; 0 is fine for non-mania replays.
    text.push_str("-12345|0|0|0,");
    compress(&text)
}

/// `LegacyReplaySoloScoreInfo`: carries the real mods (with settings), statistics and rank
/// that the legacy header can't express.
fn lazer_score_info(score: &ScoreRow) -> serde_json::Value {
    let parse = |v: &Option<String>| v.as_deref().and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok());
    let nonzero = |v: Option<serde_json::Value>| match v {
        Some(serde_json::Value::Object(map)) => serde_json::Value::Object(map.into_iter().filter(|(_, n)| n.as_i64() != Some(0)).collect()),
        _ => serde_json::json!({}),
    };
    let stable = score.client == crate::scores::STABLE;
    // The block replaces the header's counts, so stable plays bring theirs along.
    let statistics =
        parse(&score.statistics_json).or_else(|| stable.then(|| serde_json::json!(crate::lazer::json::legacy_statistics(score))));
    serde_json::json!({
        "online_id": score.id,
        "mods": crate::scoring::lazer_mod_list(stable, score.mods as u32, score.mods_json.as_deref()),
        "statistics": nonzero(statistics),
        "maximum_statistics": nonzero(parse(&score.max_statistics_json)),
        "client_version": "",
        "rank": score.grade,
        "user_id": score.user_id,
        "pauses": [],
    })
}

/// Builds a full `.osr` from a stored score and its compressed frame stream.
pub fn build_osr(score: &ScoreRow, compressed_frames: &[u8]) -> Result<Vec<u8>> {
    let lazer = score.client == crate::scores::LAZER;
    // stable plays with lazer mod settings (a custom rate or Difficulty Adjust) need the
    // score info block too, or lazer would replay them at the bitmask's rate. lazer then
    // shows their stable score as it is instead of converting it.
    let score_info = lazer || score.mods_json.is_some();
    let mut w = Writer::new();
    let ticks = EPOCH_TICKS + score.created_at * 10_000_000;
    let replay_md5 = crate::crypto::md5_hex(format!("{}{}{}", score.id, score.beatmap_md5, score.username));
    w.u8(score.mode as u8)
        .i32(if score_info { LAZER_REPLAY_VERSION } else { STABLE_REPLAY_VERSION })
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
        .bytes(compressed_frames);
    // lazer-native scores have no legacy online id; theirs lives in the score info block.
    w.i64(if lazer { -1 } else { score.id });
    if score_info {
        let info = compress(&lazer_score_info(score).to_string())?;
        w.i32(info.len() as i32).bytes(&info);
    }
    Ok(w.into_bytes())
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

    fn decompress(data: &[u8]) -> String {
        let mut out = Vec::new();
        lzma_rs::lzma_decompress(&mut Cursor::new(data), &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn frames_roundtrip_through_lzma_with_offset() {
        let frames = [Frame { time: 34.0, x: 256.0, y: 192.0, buttons: 1 }, Frame { time: 50.4, x: 300.5, y: 100.0, buttons: 0 }];
        let compressed = compress_frames(&frames, EARLY_VERSION_TIMING_OFFSET).unwrap();
        assert_eq!(decompress(&compressed), "10|256|192|1,16|300.5|100|0,-12345|0|0|0,");
    }

    fn score(client: &str) -> ScoreRow {
        ScoreRow {
            id: 7,
            user_id: 2,
            beatmap_id: 75,
            beatmap_md5: "233f55099932d0696a3ef192041bc30d".into(),
            mode: 0,
            client: client.into(),
            score: 912_345,
            max_combo: 300,
            n300: 180,
            n100: 10,
            n50: 0,
            ngeki: 0,
            nkatu: 0,
            nmiss: 0,
            mods: 64,
            mods_json: Some(r#"[{"acronym":"DT","settings":{"speed_change":1.3}}]"#.into()),
            statistics_json: Some(r#"{"great":180,"ok":10,"miss":0}"#.into()),
            max_statistics_json: Some(r#"{"great":190}"#.into()),
            accuracy: 0.97,
            grade: "S".into(),
            perfect: false,
            passed: true,
            pp: 10.0,
            has_replay: true,
            unranked: true,
            client_version: String::new(),
            created_at: 1_794_557_000,
            started_at: None,
            checksum: None,
            username: "Sylvia".into(),
            country: "DE".into(),
        }
    }

    /// Reads back the version, legacy online id and score info block the way
    /// `LegacyScoreDecoder` does.
    fn read_tail(osr: &[u8]) -> (i32, i64, Option<serde_json::Value>) {
        let mut r = Reader::new(osr);
        r.u8().unwrap();
        let version = r.i32().unwrap();
        for _ in 0..3 {
            r.string().unwrap();
        }
        r.take(6 * 2 + 4 + 2 + 1 + 4).unwrap();
        r.string().unwrap();
        r.i64().unwrap();
        let n = r.i32().unwrap();
        r.take(n as usize).unwrap();
        let online_id = r.i64().unwrap();
        let info = (version >= 30_000_001).then(|| {
            let n = r.i32().unwrap();
            serde_json::from_str(&decompress(r.take(n as usize).unwrap())).unwrap()
        });
        assert!(r.is_empty());
        (version, online_id, info)
    }

    #[test]
    fn lazer_replays_carry_mod_settings_and_no_classic() {
        let frames = compress_frames(&[Frame { time: 0.0, x: 0.0, y: 0.0, buttons: 0 }], 0.0).unwrap();
        let (version, online_id, info) = read_tail(&build_osr(&score(crate::scores::LAZER), &frames).unwrap());
        assert!(version >= 30_000_000, "lazer appends Classic below FIRST_LAZER_VERSION");
        assert_eq!(online_id, -1);
        let info = info.unwrap();
        assert_eq!(info["online_id"], 7);
        assert_eq!(info["mods"][0]["settings"]["speed_change"], 1.3);
        assert_eq!(info["statistics"], serde_json::json!({"great": 180, "ok": 10}));
        assert_eq!(info["rank"], "S");
    }

    #[test]
    fn plain_stable_replays_stay_legacy() {
        let frames = compress_frames(&[], 0.0).unwrap();
        let plain = ScoreRow { mods_json: None, statistics_json: None, max_statistics_json: None, ..score(crate::scores::STABLE) };
        let (version, online_id, info) = read_tail(&build_osr(&plain, &frames).unwrap());
        assert!(version < 30_000_000);
        assert_eq!(online_id, 7);
        assert!(info.is_none());
    }

    #[test]
    fn stable_replays_at_a_custom_rate_carry_it_with_classic_and_their_counts() {
        let frames = compress_frames(&[], 0.0).unwrap();
        let custom = ScoreRow { statistics_json: None, max_statistics_json: None, ..score(crate::scores::STABLE) };
        let (version, online_id, info) = read_tail(&build_osr(&custom, &frames).unwrap());
        assert!(version >= 30_000_001, "lazer ignores the score info block below this");
        assert_eq!(online_id, 7);
        let info = info.unwrap();
        assert_eq!(info["mods"], serde_json::json!([{"acronym": "DT", "settings": {"speed_change": 1.3}}, {"acronym": "CL"}]));
        assert_eq!(info["statistics"], serde_json::json!({"great": 180, "ok": 10}));
    }
}
