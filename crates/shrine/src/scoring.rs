//! Accuracy, grades, pp and user statistics.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use rosu_mods::GameModsIntermode;
use rosu_pp::{Beatmap as PpMap, Performance};
use serde_json::Value;
use sqlx::SqlitePool;

use crate::config::BeatmapConfig;
use crate::online::ModeStats;

pub mod mods {
    pub const NO_FAIL: u32 = 1;
    pub const EASY: u32 = 2;
    pub const HIDDEN: u32 = 8;
    pub const HARD_ROCK: u32 = 16;
    pub const DOUBLE_TIME: u32 = 64;
    pub const RELAX: u32 = 128;
    pub const HALF_TIME: u32 = 256;
    pub const NIGHTCORE: u32 = 512;
    pub const FLASHLIGHT: u32 = 1024;
    pub const AUTOPLAY: u32 = 2048;
    pub const AUTOPILOT: u32 = 8192;
    pub const CINEMA: u32 = 1 << 22;
    pub const TARGET: u32 = 1 << 23;
    pub const SCORE_V2: u32 = 1 << 29;
    /// Mods that change the playback rate; in freemod they stay match-wide.
    pub const SPEED: u32 = DOUBLE_TIME | HALF_TIME | NIGHTCORE;
    /// Scores with these do not count towards leaderboards or statistics.
    pub const UNRANKED: u32 = RELAX | AUTOPLAY | AUTOPILOT | CINEMA | TARGET | SCORE_V2;
}

/// lazer mods a score may use and still count; anything else makes it unranked.
pub const LAZER_RANKED_ACRONYMS: &[&str] = &[
    "EZ", "NF", "HT", "DC", "HR", "SD", "PF", "DT", "NC", "HD", "FI", "FL", "SO", "CL", "MR", "TD", "1K", "2K", "3K", "4K", "5K", "6K",
    "7K", "8K", "9K", "10K",
];

/// Whether a lazer mod list may count for leaderboards and pp. Rate mods count
/// at their default rates, or at any rate with `rank_custom_rates`.
pub fn lazer_mods_ranked(list: &Value, rank_custom_rates: bool) -> bool {
    list.as_array().into_iter().flatten().all(|m| {
        let acronym = m["acronym"].as_str().unwrap_or_default();
        let custom_rate = m["settings"]["speed_change"].is_number();
        LAZER_RANKED_ACRONYMS.contains(&acronym) && (rank_custom_rates || !custom_rate)
    })
}

/// Hit counts in stable's naming. For lazer scores they are derived from the statistics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hits {
    pub n300: u32,
    pub n100: u32,
    pub n50: u32,
    pub ngeki: u32,
    pub nkatu: u32,
    pub nmiss: u32,
}

impl Hits {
    pub fn total(&self, mode: u8) -> u32 {
        match mode {
            0 => self.n300 + self.n100 + self.n50 + self.nmiss,
            1 => self.n300 + self.n100 + self.nmiss,
            2 => self.n300 + self.n100 + self.n50 + self.nkatu + self.nmiss,
            _ => self.n300 + self.n100 + self.n50 + self.ngeki + self.nkatu + self.nmiss,
        }
    }

    /// Stable accuracy in 0 ..= 1.
    pub fn accuracy(&self, mode: u8) -> f64 {
        let total = self.total(mode);
        if total == 0 {
            return 0.0;
        }
        let (n300, n100, n50, geki, katu) =
            (f64::from(self.n300), f64::from(self.n100), f64::from(self.n50), f64::from(self.ngeki), f64::from(self.nkatu));
        let total = f64::from(total);
        match mode {
            0 => (300.0 * n300 + 100.0 * n100 + 50.0 * n50) / (300.0 * total),
            1 => (n300 + 0.5 * n100) / total,
            2 => (n300 + n100 + n50) / total,
            _ => (300.0 * (geki + n300) + 200.0 * katu + 100.0 * n100 + 50.0 * n50) / (300.0 * total),
        }
    }

    /// Derives stable-style counts from lazer statistics (snake_case HitResult keys).
    pub fn from_lazer_statistics(mode: u8, stats: &HashMap<String, u32>) -> Self {
        let g = |k: &str| stats.get(k).copied().unwrap_or(0);
        match mode {
            2 => Hits {
                n300: g("great"),
                n100: g("large_tick_hit"),
                n50: g("small_tick_hit"),
                nkatu: g("small_tick_miss"),
                nmiss: g("miss") + g("large_tick_miss"),
                ngeki: 0,
            },
            3 => Hits { ngeki: g("perfect"), n300: g("great"), nkatu: g("good"), n100: g("ok"), n50: g("meh"), nmiss: g("miss") },
            _ => Hits { n300: g("great"), n100: g("ok"), n50: g("meh"), nmiss: g("miss"), ngeki: 0, nkatu: 0 },
        }
    }
}

/// A play to evaluate with rosu-pp.
#[derive(Debug, Clone)]
pub struct PpInput<'a> {
    pub mode: u8,
    pub legacy_mods: u32,
    /// lazer `APIMod` list; when present it takes precedence over `legacy_mods`.
    pub lazer_mods: Option<&'a Value>,
    pub lazer_statistics: Option<&'a HashMap<String, u32>>,
    pub combo: u32,
    pub hits: Hits,
    pub passed_objects: Option<u32>,
}

#[derive(Debug, Clone, Copy)]
pub struct PpResult {
    pub pp: f64,
}

/// Rate and difficulty overrides carried in lazer mod settings.
#[derive(Debug, Default)]
struct LazerSettings {
    clock_rate: Option<f64>,
    cs: Option<f32>,
    ar: Option<f32>,
    od: Option<f32>,
    hp: Option<f32>,
}

fn lazer_mods(list: &Value) -> (GameModsIntermode, LazerSettings) {
    let mut acronyms = String::new();
    let mut settings = LazerSettings::default();
    for m in list.as_array().into_iter().flatten() {
        let Some(acronym) = m["acronym"].as_str() else { continue };
        acronyms.push_str(acronym);
        let s = &m["settings"];
        if let Some(rate) = s["speed_change"].as_f64() {
            settings.clock_rate = Some(rate);
        }
        if acronym == "DA" {
            settings.cs = s["circle_size"].as_f64().map(|v| v as f32);
            settings.ar = s["approach_rate"].as_f64().map(|v| v as f32);
            settings.od = s["overall_difficulty"].as_f64().map(|v| v as f32);
            settings.hp = s["drain_rate"].as_f64().map(|v| v as f32);
        }
    }
    (GameModsIntermode::from_acronyms(&acronyms), settings)
}

/// Legacy bitmask for a lazer mod list (mods without a legacy bit are dropped).
pub fn legacy_bits(list: &Value) -> u32 {
    lazer_mods(list).0.bits()
}

/// Acronyms for a legacy bitmask, e.g. for showing stable scores on lazer.
pub fn acronyms(bits: u32) -> Vec<String> {
    GameModsIntermode::from_bits(bits).iter().map(|m| m.acronym().as_str().to_owned()).collect()
}

pub fn calculate(path: &Path, input: &PpInput) -> Result<PpResult> {
    let map = PpMap::from_path(path)?;
    let mode = match input.mode {
        1 => rosu_pp::model::mode::GameMode::Taiko,
        2 => rosu_pp::model::mode::GameMode::Catch,
        3 => rosu_pp::model::mode::GameMode::Mania,
        _ => rosu_pp::model::mode::GameMode::Osu,
    };
    let mut perf = Performance::new(&map).mode_or_ignore(mode);
    match input.lazer_mods {
        Some(list) => {
            let (mods, s) = lazer_mods(list);
            perf = perf.mods(mods);
            if let Some(rate) = s.clock_rate {
                perf = perf.clock_rate(rate);
            }
            if let Some(v) = s.cs {
                perf = perf.cs(v, false);
            }
            if let Some(v) = s.ar {
                perf = perf.ar(v, false);
            }
            if let Some(v) = s.od {
                perf = perf.od(v, false);
            }
            if let Some(v) = s.hp {
                perf = perf.hp(v, false);
            }
            let classic = list.as_array().is_some_and(|l| l.iter().any(|m| m["acronym"] == "CL"));
            perf = perf.lazer(!classic);
        }
        None => perf = perf.mods(input.legacy_mods).lazer(false),
    }
    let h = input.hits;
    perf = perf.combo(input.combo).n300(h.n300).n100(h.n100).n50(h.n50).n_geki(h.ngeki).n_katu(h.nkatu).misses(h.nmiss);
    if let (Some(stats), 0) = (input.lazer_statistics, input.mode) {
        let g = |k: &str| stats.get(k).copied().unwrap_or(0);
        perf = perf.large_tick_hits(g("large_tick_hit")).small_tick_hits(g("small_tick_hit")).slider_end_hits(g("slider_tail_hit"));
    }
    if let Some(n) = input.passed_objects {
        perf = perf.passed_objects(n);
    }
    let attrs = perf.calculate();
    let pp = if attrs.pp().is_finite() { attrs.pp() } else { 0.0 };
    Ok(PpResult { pp })
}

/// pp for an FC at several accuracies, used by the chat bot.
pub fn pp_table(path: &Path, mode: u8, mods: u32, accuracies: &[f64]) -> Result<(f64, Vec<f64>)> {
    let map = PpMap::from_path(path)?;
    let mode = match mode {
        1 => rosu_pp::model::mode::GameMode::Taiko,
        2 => rosu_pp::model::mode::GameMode::Catch,
        3 => rosu_pp::model::mode::GameMode::Mania,
        _ => rosu_pp::model::mode::GameMode::Osu,
    };
    let diff = rosu_pp::Difficulty::new().mods(mods).calculate(&map);
    let stars = diff.stars();
    let mut out = Vec::new();
    let mut attrs = diff;
    for &acc in accuracies {
        let perf = Performance::new(attrs).mode_or_ignore(mode).mods(mods).accuracy(acc).lazer(false).calculate();
        out.push(perf.pp());
        attrs = perf.into();
    }
    Ok((stars, out))
}

/// [`recalculate_stats`] for every player and mode. Returns the number of players.
pub async fn recalculate_all(db: &SqlitePool, config: &BeatmapConfig) -> Result<usize> {
    let users: Vec<(i64,)> = sqlx::query_as("SELECT id FROM users WHERE id != 1").fetch_all(db).await?;
    for (id,) in &users {
        for mode in 0..4 {
            recalculate_stats(db, config, *id, mode).await?;
        }
    }
    Ok(users.len())
}

/// Recomputes the derived statistics (pp, accuracy, ranked score, grades,
/// max combo) of one user in one mode from their scores.
pub async fn recalculate_stats(db: &SqlitePool, config: &BeatmapConfig, user_id: i64, mode: i64) -> Result<()> {
    // Best pp per beatmap across both clients; unranked mods are stored with pp = 0.
    // The map must still award pp now (the same rule as `Beatmap::awards_pp`):
    // turning `rank_all` or `pp_for_loved` off, or a map losing its status, takes
    // the pp stored for it away again.
    let top: Vec<(f64, f64)> = sqlx::query_as(
        "SELECT MAX(s.pp) AS pp, s.accuracy FROM scores s JOIN beatmaps b ON b.md5 = s.beatmap_md5
         WHERE s.user_id = ? AND s.mode = ? AND s.passed = 1 AND s.pp > 0 AND s.unranked = 0
           AND (b.status IN (1, 2) OR (b.status = 4 AND ?))
         GROUP BY s.beatmap_md5 ORDER BY pp DESC LIMIT 1000",
    )
    .bind(user_id)
    .bind(mode)
    .bind(config.pp_for_loved)
    .fetch_all(db)
    .await?;
    let weighted_pp: f64 = top.iter().take(100).enumerate().map(|(i, (pp, _))| pp * 0.95f64.powi(i as i32)).sum();
    let bonus = 416.6667 * (1.0 - 0.9994f64.powi(top.len() as i32));
    let pp = if top.is_empty() { 0.0 } else { weighted_pp + bonus };
    let n = top.len().min(100);
    let accuracy = if n == 0 {
        0.0
    } else {
        let weighted: f64 = top.iter().take(100).enumerate().map(|(i, (_, acc))| acc * 0.95f64.powi(i as i32)).sum();
        weighted * 100.0 / (20.0 * (1.0 - 0.95f64.powi(n as i32)))
    };

    // Best score per (beatmap, client) on ranked maps for ranked score and grades.
    let best: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT score, grade, max_combo FROM (
            SELECT s.score, s.grade, s.max_combo,
                   ROW_NUMBER() OVER (PARTITION BY s.beatmap_md5, s.client ORDER BY s.score DESC, s.id) AS rn
            FROM scores s JOIN beatmaps b ON b.md5 = s.beatmap_md5
            WHERE s.user_id = ? AND s.mode = ? AND s.passed = 1 AND b.status IN (1, 2, 4) AND s.unranked = 0
         ) WHERE rn = 1",
    )
    .bind(user_id)
    .bind(mode)
    .fetch_all(db)
    .await?;
    let ranked_score: i64 = best.iter().map(|(s, _, _)| s).sum();
    let max_combo = best.iter().map(|(_, _, c)| *c).max().unwrap_or(0);
    let count = |g: &str| best.iter().filter(|(_, grade, _)| grade == g).count() as i64;

    sqlx::query(
        "UPDATE user_stats SET pp = ?, accuracy = ?, ranked_score = ?, max_combo = MAX(max_combo, ?),
            count_xh = ?, count_x = ?, count_sh = ?, count_s = ?, count_a = ? WHERE user_id = ? AND mode = ?",
    )
    .bind(pp)
    .bind(accuracy)
    .bind(ranked_score)
    .bind(max_combo)
    .bind(count("XH"))
    .bind(count("X"))
    .bind(count("SH"))
    .bind(count("S"))
    .bind(count("A"))
    .bind(user_id)
    .bind(mode)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn load_stats(db: &SqlitePool, user_id: i64) -> Result<[ModeStats; 4]> {
    let mut out: [ModeStats; 4] = Default::default();
    let rows: Vec<StatsRow> = sqlx::query_as("SELECT * FROM user_stats WHERE user_id = ?").bind(user_id).fetch_all(db).await?;
    for row in rows {
        let Some(slot) = out.get_mut(row.mode as usize) else { continue };
        let rank: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) + 1 FROM user_stats s JOIN users u ON u.id = s.user_id
             WHERE s.mode = ? AND s.pp > ? AND (u.privileges & 1) = 1",
        )
        .bind(row.mode)
        .bind(row.pp)
        .fetch_one(db)
        .await?;
        *slot = ModeStats {
            ranked_score: row.ranked_score,
            total_score: row.total_score,
            playcount: row.playcount,
            playtime: row.playtime,
            total_hits: row.total_hits,
            max_combo: row.max_combo,
            accuracy: row.accuracy,
            pp: row.pp,
            rank: if row.pp > 0.0 { rank.0 } else { 0 },
            count_xh: row.count_xh,
            count_x: row.count_x,
            count_sh: row.count_sh,
            count_s: row.count_s,
            count_a: row.count_a,
        };
    }
    Ok(out)
}

#[derive(sqlx::FromRow)]
struct StatsRow {
    mode: i64,
    ranked_score: i64,
    total_score: i64,
    playcount: i64,
    playtime: i64,
    total_hits: i64,
    max_combo: i64,
    accuracy: f64,
    pp: f64,
    count_xh: i64,
    count_x: i64,
    count_sh: i64,
    count_s: i64,
    count_a: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pp_on_a_loved_map_follows_its_current_eligibility() {
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        for sql in [
            "INSERT INTO users (id, username, username_safe, email, password_bcrypt, created_at, last_seen) VALUES (2, 'p', 'p', 'p@x', '*', 0, 0)",
            "INSERT INTO user_stats (user_id, mode) VALUES (2, 0)",
            // Officially loved, currently served as ranked by rank_all.
            "INSERT INTO beatmaps (id, set_id, md5, status, official_status, mode, artist, title, version, creator, filename, total_length,
                max_combo, bpm, cs, ar, od, hp, stars, last_update, fetched_at)
             VALUES (1, 1, 'm', 1, 4, 0, '', '', '', '', '', 0, 0, 0, 0, 0, 0, 0, 5, '', 0)",
            "INSERT INTO scores (user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu, nmiss,
                mods, accuracy, grade, perfect, passed, pp, created_at)
             VALUES (2, 1, 'm', 0, 'lazer', 1, 1, 1, 0, 0, 0, 0, 0, 0, 1.0, 'X', 1, 1, 100.0, 0)",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        let pp = async |config: &BeatmapConfig| {
            recalculate_stats(&db, config, 2, 0).await.unwrap();
            sqlx::query_scalar::<_, f64>("SELECT pp FROM user_stats WHERE user_id = 2").fetch_one(&db).await.unwrap()
        };
        let loved_without_pp = BeatmapConfig::default();
        assert!(pp(&loved_without_pp).await > 0.0);
        // rank_all switched off: the map is loved again and loved maps don't award pp.
        sqlx::query("UPDATE beatmaps SET status = official_status").execute(&db).await.unwrap();
        assert_eq!(pp(&loved_without_pp).await, 0.0);
        assert!(pp(&BeatmapConfig { pp_for_loved: true, ..BeatmapConfig::default() }).await > 0.0);
    }

    #[test]
    fn osu_accuracy() {
        let ss = Hits { n300: 100, ..Default::default() };
        assert_eq!(ss.accuracy(0), 1.0);
        let s_rank = Hits { n300: 95, n100: 5, ..Default::default() };
        assert!((s_rank.accuracy(0) - (28500.0 + 500.0) / 30000.0).abs() < 1e-9);
    }

    #[test]
    fn mania_accuracy_counts_geki_as_300() {
        let h = Hits { ngeki: 50, n300: 50, nkatu: 10, ..Default::default() };
        assert!((h.accuracy(3) - (300.0 * 100.0 + 2000.0) / (300.0 * 110.0)).abs() < 1e-9);
    }

    #[test]
    fn lazer_mod_conversion() {
        let list: Value = serde_json::json!([{"acronym": "HD"}, {"acronym": "DT", "settings": {"speed_change": 1.3}}, {"acronym": "CL"}]);
        assert_eq!(legacy_bits(&list), mods::HIDDEN | mods::DOUBLE_TIME);
        assert_eq!(acronyms(mods::HIDDEN | mods::HARD_ROCK), vec!["HD", "HR"]);
    }

    #[test]
    fn custom_rates_are_ranked_only_when_enabled() {
        let custom = serde_json::json!([{"acronym": "DT", "settings": {"speed_change": 1.3}}]);
        let default_rate = serde_json::json!([{"acronym": "DT"}]);
        let relax = serde_json::json!([{"acronym": "RX"}, {"acronym": "HT", "settings": {"speed_change": 0.8}}]);
        assert!(!lazer_mods_ranked(&custom, false));
        assert!(lazer_mods_ranked(&custom, true));
        assert!(lazer_mods_ranked(&default_rate, false));
        // The option only lifts the rate restriction, not the mod allowlist.
        assert!(!lazer_mods_ranked(&relax, true));
    }
}
