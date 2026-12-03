//! osu-web shaped JSON for lazer.

use std::collections::HashMap;

use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::{Value, json};

use crate::config::Config;
use crate::online::ModeStats;
use crate::scores::ScoreRow;
use crate::scoring;
use crate::state::AppState;
use crate::users::User;

pub const MODES: [&str; 4] = ["osu", "taiko", "fruits", "mania"];

pub fn mode_from_name(name: &str) -> Option<u8> {
    MODES.iter().position(|m| *m == name).map(|i| i as u8)
}

pub fn iso(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0).unwrap_or_default().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn score_for_level(level: u32) -> f64 {
    let n = f64::from(level);
    if level <= 100 {
        if level < 2 {
            return 0.0;
        }
        5000.0 / 3.0 * (4.0 * n.powi(3) - 3.0 * n.powi(2) - n) + 1.25 * 1.8f64.powf(n - 60.0)
    } else {
        26_931_190_827.0 + 99_999_999_999.0 * (n - 100.0)
    }
}

/// (level, progress percent) from total score, osu! formula.
pub fn level(total_score: i64) -> (u32, u32) {
    let score = total_score as f64;
    let mut lv = 1;
    while score >= score_for_level(lv + 1) && lv < 1000 {
        lv += 1;
    }
    let (lo, hi) = (score_for_level(lv), score_for_level(lv + 1));
    let progress = if hi > lo { ((score - lo) / (hi - lo) * 100.0).clamp(0.0, 99.0) as u32 } else { 0 };
    (lv, progress)
}

pub fn statistics(s: &ModeStats) -> Value {
    let (current, progress) = level(s.total_score);
    json!({
        "level": {"current": current, "progress": progress},
        "is_ranked": s.pp > 0.0,
        "global_rank": if s.rank > 0 { json!(s.rank) } else { Value::Null },
        "country_rank": Value::Null,
        "pp": s.pp,
        "ranked_score": s.ranked_score,
        "hit_accuracy": s.accuracy,
        "play_count": s.playcount,
        "play_time": s.playtime,
        "total_score": s.total_score,
        "total_hits": s.total_hits,
        "maximum_combo": s.max_combo,
        "replays_watched_by_others": 0,
        "grade_counts": {"ssh": s.count_xh, "ss": s.count_x, "sh": s.count_sh, "s": s.count_s, "a": s.count_a},
    })
}

/// `{web base}/a/{id}?{version}`. Stock lazer only loads images from `*.ppy.sh`;
/// the Shrine launcher also trusts the server's own API/website host, which is
/// why this uses the web host rather than `a.<domain>`. The version (avatar file
/// mtime) changes the URL when a player uploads a new picture, because lazer
/// caches textures by URL for the whole session.
pub fn avatar_url(config: &Config, id: i64) -> String {
    let version = ["png", "jpg"]
        .iter()
        .find_map(|ext| std::fs::metadata(config.data_path(format!("avatars/{id}.{ext}"))).ok()?.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    format!("{}/a/{id}?{version}", crate::web::base_url(config))
}

/// Compact user for leaderboards, chat and score listings.
pub fn compact_user(app: &AppState, id: i64, username: &str, country: &str) -> Value {
    let version = app.avatar_version(id);
    json!({
        "id": id,
        "username": username,
        "country_code": country,
        "avatar_url": format!("{}/a/{id}?{version}", crate::web::base_url(&app.config)),
        "is_online": app.online.is_online(id as i32),
        "is_bot": id == i64::from(crate::users::BOT_ID),
        "is_supporter": true,
        "default_group": "default",
    })
}

pub fn user(app: &AppState, user: &User, stats: &[ModeStats; 4], mode: u8) -> Value {
    let mut v = compact_user(app, user.id, &user.username, &user.country);
    let rulesets: serde_json::Map<String, Value> = MODES.iter().zip(stats).map(|(m, s)| ((*m).to_owned(), statistics(s))).collect();
    let cover = crate::images::banner_url(&app.config, user.id);
    let extra = json!({
        "cover_url": cover,
        "cover": {"custom_url": cover, "url": cover, "id": Value::Null},
        "join_date": iso(user.created_at),
        "last_visit": iso(user.last_seen.max(user.created_at)),
        "pm_friends_only": false,
        "is_active": true,
        "is_restricted": user.privileges & crate::users::privileges::UNRESTRICTED == 0,
        "playmode": MODES[mode as usize],
        "playstyle": [],
        "previous_usernames": [],
        "groups": [],
        "badges": [],
        "user_achievements": [],
        "monthly_playcounts": [],
        "replays_watched_counts": [],
        "rank_history": Value::Null,
        "kudosu": {"total": 0, "available": 0},
        "follower_count": 0,
        "support_level": 3,
        "profile_order": ["me", "recent_activity", "top_ranks", "medals", "historical", "beatmaps", "kudosu"],
        "page": {"html": "", "raw": user.userpage},
        "country": {"code": user.country, "name": crate::country::name(&user.country).unwrap_or(&user.country)},
        "statistics": statistics(&stats[mode as usize]),
        "statistics_rulesets": rulesets,
    });
    if let (Value::Object(base), Value::Object(extra)) = (&mut v, extra) {
        base.extend(extra);
    }
    v
}

/// Normalises a mirror (osu!api v2) beatmap object: lazer wants numeric `status`.
pub fn normalise_beatmap(b: &mut Value) {
    if let Some(ranked) = b.get("ranked").and_then(Value::as_i64) {
        b["status"] = json!(ranked);
    }
    if let Some(obj) = b.as_object_mut() {
        obj.remove("failtimes");
        obj.remove("current_user_playcount");
    }
}

/// Normalises a mirror beatmapset, including its beatmaps (and drops nulls lazer dislikes).
pub fn normalise_set(set: &mut Value) {
    normalise_beatmap(set);
    if let Some(beatmaps) = set.get_mut("beatmaps").and_then(Value::as_array_mut) {
        for b in beatmaps {
            normalise_beatmap(b);
        }
    }
    if let Some(converts) = set.get_mut("converts").and_then(Value::as_array_mut) {
        for b in converts {
            normalise_beatmap(b);
        }
    }
    if let Some(obj) = set.as_object_mut() {
        // `user: null` crashes APIBeatmapSet's setter.
        if obj.get("user").is_some_and(Value::is_null) {
            obj.remove("user");
        }
        for key in ["description", "genre", "language", "availability", "hype", "nominations_summary", "covers"] {
            if obj.get(key).is_some_and(Value::is_null) {
                obj.remove(key);
            }
        }
    }
}

/// A beatmap from a set JSON with the set (without its beatmaps) nested.
pub fn beatmap_with_set(set: &Value, beatmap_id: i64) -> Option<Value> {
    let mut set = set.clone();
    normalise_set(&mut set);
    let beatmaps = set.get("beatmaps").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut map = beatmaps.into_iter().find(|b| b["id"].as_i64() == Some(beatmap_id))?;
    if let Some(obj) = set.as_object_mut() {
        obj.remove("beatmaps");
        obj.remove("converts");
    }
    map["beatmapset"] = set;
    Some(map)
}

pub(crate) fn legacy_statistics(s: &ScoreRow) -> HashMap<&'static str, i64> {
    let mut stats = HashMap::new();
    let mut put = |k: &'static str, v: i64| {
        if v > 0 {
            stats.insert(k, v);
        }
    };
    match s.mode {
        1 => {
            put("great", s.n300);
            put("ok", s.n100);
            put("miss", s.nmiss);
        }
        2 => {
            put("great", s.n300);
            put("large_tick_hit", s.n100);
            put("small_tick_hit", s.n50);
            put("small_tick_miss", s.nkatu);
            put("miss", s.nmiss);
        }
        3 => {
            put("perfect", s.ngeki);
            put("great", s.n300);
            put("good", s.nkatu);
            put("ok", s.n100);
            put("meh", s.n50);
            put("miss", s.nmiss);
        }
        _ => {
            put("great", s.n300);
            put("ok", s.n100);
            put("meh", s.n50);
            put("miss", s.nmiss);
        }
    }
    stats
}

/// SoloScoreInfo for a stored score (lazer or stable).
pub fn score(app: &AppState, s: &ScoreRow) -> Value {
    let parse = |v: &Option<String>| v.as_deref().and_then(|j| serde_json::from_str::<Value>(j).ok());
    let is_lazer = s.client == crate::scores::LAZER;
    let mods = scoring::lazer_mod_list(!is_lazer, s.mods as u32, s.mods_json.as_deref());
    let statistics = parse(&s.statistics_json).unwrap_or_else(|| json!(legacy_statistics(s)));
    let maximum_statistics = parse(&s.max_statistics_json).unwrap_or_else(|| json!({}));
    let mut v = json!({
        "id": s.id,
        "user_id": s.user_id,
        "user": compact_user(app, s.user_id, &s.username, &s.country),
        "beatmap_id": s.beatmap_id,
        "ruleset_id": s.mode,
        "total_score": s.score,
        "total_score_without_mods": s.score,
        "accuracy": s.accuracy,
        "max_combo": s.max_combo,
        "rank": s.grade,
        "passed": s.passed,
        "mods": mods,
        "statistics": statistics,
        "maximum_statistics": maximum_statistics,
        "ended_at": iso(s.created_at),
        "pp": if s.pp > 0.0 { json!(s.pp) } else { Value::Null },
        "has_replay": s.has_replay,
        "ranked": !s.unranked,
        "preserve": true,
        "processed": true,
        "pauses": [],
    });
    if let Some(started) = s.started_at {
        v["started_at"] = json!(iso(started));
    }
    if !is_lazer {
        v["legacy_total_score"] = json!(s.score);
        v["legacy_score_id"] = json!(s.id);
    }
    v
}

struct IsoTime(i64);

impl Serialize for IsoTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let dt = chrono::DateTime::from_timestamp(self.0, 0).unwrap_or_default();
        serializer.collect_str(&dt.format("%Y-%m-%dT%H:%M:%SZ"))
    }
}

struct AvatarUrl<'a> {
    base: &'a str,
    id: i64,
    version: u64,
}

impl Serialize for AvatarUrl<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!("{}/a/{}?{}", self.base, self.id, self.version))
    }
}

#[derive(serde::Serialize)]
pub struct CompactUserJson<'a> {
    id: i64,
    username: &'a str,
    country_code: &'a str,
    avatar_url: AvatarUrl<'a>,
    is_online: bool,
    is_bot: bool,
    is_supporter: bool,
    default_group: &'static str,
}

struct ScoreMods<'a> {
    stable: bool,
    bits: u32,
    mods_json: Option<&'a str>,
}

#[derive(serde::Serialize)]
struct Acronym<'a> {
    acronym: &'a str,
}

impl Serialize for ScoreMods<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(raw) = self.mods_json
            && let Ok(Value::Array(mut list)) = serde_json::from_str::<Value>(raw)
        {
            if self.stable && !list.iter().any(|m| m["acronym"] == "CL") {
                list.push(json!({ "acronym": "CL" }));
            }
            return list.serialize(serializer);
        }
        let mods = rosu_mods::GameModsIntermode::from_bits(self.bits);
        let mut seq = serializer.serialize_seq(None)?;
        let mut has_cl = false;
        for m in mods.iter() {
            let acronym = m.acronym();
            let a = acronym.as_str();
            if a == "CL" {
                has_cl = true;
            }
            seq.serialize_element(&Acronym { acronym: a })?;
        }
        if self.stable && !has_cl {
            seq.serialize_element(&Acronym { acronym: "CL" })?;
        }
        seq.end()
    }
}

struct ScoreStats<'a> {
    row: &'a ScoreRow,
}

impl Serialize for ScoreStats<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(raw) = self.row.statistics_json.as_deref()
            && let Ok(val) = serde_json::from_str::<Value>(raw)
        {
            return val.serialize(serializer);
        }
        let s = self.row;
        let mut map = serializer.serialize_map(None)?;
        let mut put = |k: &'static str, v: i64| -> Result<(), S::Error> {
            if v > 0 {
                map.serialize_entry(k, &v)?;
            }
            Ok(())
        };
        match s.mode {
            1 => {
                put("great", s.n300)?;
                put("ok", s.n100)?;
                put("miss", s.nmiss)?;
            }
            2 => {
                put("great", s.n300)?;
                put("large_tick_hit", s.n100)?;
                put("small_tick_hit", s.n50)?;
                put("small_tick_miss", s.nkatu)?;
                put("miss", s.nmiss)?;
            }
            3 => {
                put("perfect", s.ngeki)?;
                put("great", s.n300)?;
                put("good", s.nkatu)?;
                put("ok", s.n100)?;
                put("meh", s.n50)?;
                put("miss", s.nmiss)?;
            }
            _ => {
                put("great", s.n300)?;
                put("ok", s.n100)?;
                put("meh", s.n50)?;
                put("miss", s.nmiss)?;
            }
        }
        map.end()
    }
}

struct MaxStats<'a>(Option<&'a str>);

impl Serialize for MaxStats<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(raw) = self.0
            && let Ok(val) = serde_json::from_str::<Value>(raw)
        {
            return val.serialize(serializer);
        }
        serializer.serialize_map(Some(0))?.end()
    }
}

#[derive(serde::Serialize)]
pub struct ScoreJson<'a> {
    id: i64,
    user_id: i64,
    user: CompactUserJson<'a>,
    beatmap_id: i64,
    ruleset_id: i64,
    total_score: i64,
    total_score_without_mods: i64,
    accuracy: f64,
    max_combo: i64,
    rank: &'a str,
    passed: bool,
    mods: ScoreMods<'a>,
    statistics: ScoreStats<'a>,
    maximum_statistics: MaxStats<'a>,
    ended_at: IsoTime,
    pp: Option<f64>,
    has_replay: bool,
    ranked: bool,
    preserve: bool,
    processed: bool,
    pauses: [(); 0],
    #[serde(skip_serializing_if = "Option::is_none")]
    started_at: Option<IsoTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    legacy_total_score: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    legacy_score_id: Option<i64>,
}

/// Zero-`Value` serializer for SoloScoreInfo, avoiding intermediate `serde_json::Map` allocations.
pub fn score_json<'a>(app: &AppState, base_url: &'a str, s: &'a ScoreRow) -> ScoreJson<'a> {
    let is_lazer = s.client == crate::scores::LAZER;
    ScoreJson {
        id: s.id,
        user_id: s.user_id,
        user: CompactUserJson {
            id: s.user_id,
            username: &s.username,
            country_code: &s.country,
            avatar_url: AvatarUrl { base: base_url, id: s.user_id, version: app.avatar_version(s.user_id) },
            is_online: app.online.is_online(s.user_id as i32),
            is_bot: s.user_id == i64::from(crate::users::BOT_ID),
            is_supporter: true,
            default_group: "default",
        },
        beatmap_id: s.beatmap_id,
        ruleset_id: s.mode,
        total_score: s.score,
        total_score_without_mods: s.score,
        accuracy: s.accuracy,
        max_combo: s.max_combo,
        rank: &s.grade,
        passed: s.passed,
        mods: ScoreMods { stable: !is_lazer, bits: s.mods as u32, mods_json: s.mods_json.as_deref() },
        statistics: ScoreStats { row: s },
        maximum_statistics: MaxStats(s.max_statistics_json.as_deref()),
        ended_at: IsoTime(s.created_at),
        pp: (s.pp > 0.0).then_some(s.pp),
        has_replay: s.has_replay,
        ranked: !s.unranked,
        preserve: true,
        processed: true,
        pauses: [],
        started_at: s.started_at.map(IsoTime),
        legacy_total_score: (!is_lazer).then_some(s.score),
        legacy_score_id: (!is_lazer).then_some(s.id),
    }
}
