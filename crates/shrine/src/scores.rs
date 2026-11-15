//! Score storage, submission bookkeeping and leaderboards shared by both clients.

use anyhow::Result;
use sqlx::{AssertSqlSafe, FromRow, SqlitePool};

use crate::beatmaps::Beatmap;
use crate::online::{ModeStats, now};
use crate::scoring::{self, Hits};
use crate::state::AppState;

pub const STABLE: &str = "stable";
pub const LAZER: &str = "lazer";

#[derive(Debug, Clone, FromRow)]
#[allow(dead_code, reason = "mirrors the scores table")]
pub struct ScoreRow {
    pub id: i64,
    pub user_id: i64,
    pub beatmap_id: i64,
    pub beatmap_md5: String,
    pub mode: i64,
    pub client: String,
    pub score: i64,
    pub max_combo: i64,
    pub n300: i64,
    pub n100: i64,
    pub n50: i64,
    pub ngeki: i64,
    pub nkatu: i64,
    pub nmiss: i64,
    pub mods: i64,
    pub mods_json: Option<String>,
    pub statistics_json: Option<String>,
    pub max_statistics_json: Option<String>,
    pub accuracy: f64,
    pub grade: String,
    pub perfect: bool,
    pub passed: bool,
    pub pp: f64,
    pub has_replay: bool,
    pub unranked: bool,
    pub client_version: String,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub checksum: Option<String>,
    pub username: String,
    pub country: String,
}

const SELECT: &str = "SELECT s.*, u.username, u.country FROM scores s JOIN users u ON u.id = s.user_id";

pub struct NewScore {
    pub user_id: i64,
    pub mode: u8,
    pub client: &'static str,
    pub score: i64,
    pub max_combo: i64,
    pub hits: Hits,
    pub mods: u32,
    pub mods_json: Option<serde_json::Value>,
    pub statistics: Option<std::collections::HashMap<String, u32>>,
    pub max_statistics: Option<std::collections::HashMap<String, u32>>,
    pub accuracy: f64,
    pub grade: String,
    pub perfect: bool,
    pub passed: bool,
    pub unranked: bool,
    pub client_version: String,
    pub checksum: Option<String>,
    pub started_at: Option<i64>,
    /// Seconds of the map played, for playtime statistics.
    pub playtime: i64,
}

pub struct Submitted {
    pub id: i64,
    pub pp: f64,
    pub previous_best: Option<(ScoreRow, i64)>,
    pub new_best: Option<(ScoreRow, i64)>,
    pub stats_before: ModeStats,
    pub stats_after: ModeStats,
}

/// Leaderboard filter.
#[derive(Debug, Clone)]
pub enum Scope {
    Global,
    Mods(u32),
    Friends(i64),
    Country(String),
}

fn scope_sql(scope: &Scope) -> (&'static str, Option<String>) {
    match scope {
        Scope::Global => ("", None),
        Scope::Mods(m) => (" AND s.mods = ?", Some(m.to_string())),
        Scope::Friends(uid) => {
            (" AND (s.user_id = ?1x OR s.user_id IN (SELECT friend_id FROM friends WHERE user_id = ?1x))", Some(uid.to_string()))
        }
        Scope::Country(c) => (" AND u.country = ?", Some(c.clone())),
    }
}

/// Best score per user on a beatmap for one client family, ordered by score.
pub async fn leaderboard(db: &SqlitePool, md5: &str, mode: u8, client: &str, scope: &Scope, limit: i64) -> Result<Vec<ScoreRow>> {
    let (filter, arg) = scope_sql(scope);
    // Friends filter needs the id twice; expand the placeholder marker.
    let filter = filter.replace("?1x", "?");
    let sql = format!(
        "SELECT * FROM (
            {SELECT}, ROW_NUMBER() OVER (PARTITION BY s.user_id ORDER BY s.score DESC, s.id) AS rn
            FROM scores s JOIN users u ON u.id = s.user_id
            WHERE s.beatmap_md5 = ? AND s.mode = ? AND s.client = ? AND s.passed = 1 AND s.unranked = 0 AND (u.privileges & 1) = 1{filter}
         ) WHERE rn = 1 ORDER BY score DESC, id LIMIT ?",
        SELECT = "SELECT s.*, u.username, u.country"
    );
    let mut q = sqlx::query_as::<_, ScoreRow>(AssertSqlSafe(sql)).bind(md5).bind(i64::from(mode)).bind(client);
    if let Some(a) = &arg {
        q = q.bind(a);
        if matches!(scope, Scope::Friends(_)) {
            q = q.bind(a);
        }
    }
    Ok(q.bind(limit).fetch_all(db).await?)
}

/// A user's best score on a map and its leaderboard position.
pub async fn personal_best(
    db: &SqlitePool,
    md5: &str,
    mode: u8,
    client: &str,
    user_id: i64,
    mods: Option<u32>,
) -> Result<Option<(ScoreRow, i64)>> {
    let mods_filter = if mods.is_some() { " AND s.mods = ?" } else { "" };
    let sql = format!(
        "{SELECT} WHERE s.beatmap_md5 = ? AND s.mode = ? AND s.client = ? AND s.user_id = ? AND s.passed = 1 AND s.unranked = 0{mods_filter}
         ORDER BY s.score DESC, s.id LIMIT 1"
    );
    let mut q = sqlx::query_as::<_, ScoreRow>(AssertSqlSafe(sql)).bind(md5).bind(i64::from(mode)).bind(client).bind(user_id);
    if let Some(m) = mods {
        q = q.bind(i64::from(m));
    }
    let Some(best) = q.fetch_optional(db).await? else { return Ok(None) };
    let sql = format!(
        "SELECT COUNT(DISTINCT s.user_id) + 1 FROM scores s JOIN users u ON u.id = s.user_id
         WHERE s.beatmap_md5 = ? AND s.mode = ? AND s.client = ? AND s.passed = 1 AND s.unranked = 0 AND (u.privileges & 1) = 1
           AND s.user_id != ? AND s.score > ?{mods_filter}"
    );
    let mut q = sqlx::query_as::<_, (i64,)>(AssertSqlSafe(sql)).bind(md5).bind(i64::from(mode)).bind(client).bind(user_id).bind(best.score);
    if let Some(m) = mods {
        q = q.bind(i64::from(m));
    }
    let (rank,) = q.fetch_one(db).await?;
    Ok(Some((best, rank)))
}

pub async fn by_id(db: &SqlitePool, id: i64) -> Result<Option<ScoreRow>> {
    Ok(sqlx::query_as(AssertSqlSafe(format!("{SELECT} WHERE s.id = ?"))).bind(id).fetch_optional(db).await?)
}

pub async fn by_checksum(db: &SqlitePool, checksum: &str) -> Result<Option<ScoreRow>> {
    Ok(sqlx::query_as(AssertSqlSafe(format!("{SELECT} WHERE s.checksum = ?"))).bind(checksum).fetch_optional(db).await?)
}

pub async fn latest_by_user(db: &SqlitePool, user_id: i64) -> Result<Option<ScoreRow>> {
    Ok(sqlx::query_as(AssertSqlSafe(format!("{SELECT} WHERE s.user_id = ? ORDER BY s.id DESC LIMIT 1")))
        .bind(user_id)
        .fetch_optional(db)
        .await?)
}

pub fn replay_path(app: &AppState, score_id: i64) -> std::path::PathBuf {
    app.config.data_path(format!("replays/{score_id}.osr"))
}

/// Complete replay file, shared by the public website and the authenticated API.
/// Stable stores compressed frames; lazer stores a complete `.osr`.
pub async fn replay_bytes(app: &AppState, score: &ScoreRow) -> Result<Option<Vec<u8>>> {
    if !score.has_replay {
        return Ok(None);
    }
    let data = match tokio::fs::read(replay_path(app, score.id)).await {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if score.client == STABLE { Ok(Some(crate::replay::build_osr(score, &data)?)) } else { Ok(Some(data)) }
}

/// Stores a score, its pp and replay, and updates statistics.
pub async fn submit(app: &AppState, map: &Beatmap, new: NewScore, replay: Option<&[u8]>) -> Result<Submitted> {
    let mode = new.mode;
    let pp = if new.passed && !new.unranked && map.awards_pp(&app.config.beatmaps) {
        match app.beatmaps.osu_file(map).await {
            Ok(path) => {
                let (mods_json, stats, hits, combo, legacy) =
                    (new.mods_json.clone(), new.statistics.clone(), new.hits, new.max_combo as u32, new.mods);
                let input = move || {
                    scoring::calculate(
                        &path,
                        &scoring::PpInput {
                            mode,
                            legacy_mods: legacy,
                            lazer_mods: mods_json.as_ref(),
                            lazer_statistics: stats.as_ref(),
                            combo,
                            hits,
                            passed_objects: None,
                        },
                    )
                };
                tokio::task::spawn_blocking(input).await??.pp
            }
            Err(e) => {
                tracing::warn!("no .osu for beatmap {}: {e:#}; storing score without pp", map.id);
                0.0
            }
        }
    } else {
        0.0
    };

    let stats_before = crate::scoring::load_stats(&app.db, new.user_id).await?[mode as usize].clone();
    let previous_best = personal_best(&app.db, &map.md5, mode, new.client, new.user_id, None).await?;

    let json = |v: &Option<std::collections::HashMap<String, u32>>| v.as_ref().map(|m| serde_json::to_string(m).unwrap_or_default());
    let id = sqlx::query(
        "INSERT INTO scores (user_id, beatmap_id, beatmap_md5, mode, client, score, max_combo, n300, n100, n50, ngeki, nkatu, nmiss,
            mods, mods_json, statistics_json, max_statistics_json, accuracy, grade, perfect, passed, pp, has_replay, unranked,
            client_version, created_at, started_at, checksum)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(new.user_id)
    .bind(map.id)
    .bind(&map.md5)
    .bind(i64::from(mode))
    .bind(new.client)
    .bind(new.score)
    .bind(new.max_combo)
    .bind(new.hits.n300)
    .bind(new.hits.n100)
    .bind(new.hits.n50)
    .bind(new.hits.ngeki)
    .bind(new.hits.nkatu)
    .bind(new.hits.nmiss)
    .bind(i64::from(new.mods))
    .bind(new.mods_json.as_ref().map(|v| v.to_string()))
    .bind(json(&new.statistics))
    .bind(json(&new.max_statistics))
    .bind(new.accuracy)
    .bind(&new.grade)
    .bind(new.perfect)
    .bind(new.passed)
    .bind(pp)
    .bind(replay.is_some())
    .bind(new.unranked)
    .bind(&new.client_version)
    .bind(now())
    .bind(new.started_at)
    .bind(&new.checksum)
    .execute(&app.db)
    .await?
    .last_insert_rowid();

    if let Some(data) = replay {
        tokio::fs::write(replay_path(app, id), data).await?;
    }

    let hits = i64::from(new.hits.n300 + new.hits.n100 + new.hits.n50 + if mode >= 2 { new.hits.ngeki + new.hits.nkatu } else { 0 });
    sqlx::query(
        "UPDATE user_stats SET playcount = playcount + 1, total_score = total_score + ?, playtime = playtime + ?, total_hits = total_hits + ?
         WHERE user_id = ? AND mode = ?",
    )
    .bind(new.score)
    .bind(new.playtime)
    .bind(hits)
    .bind(new.user_id)
    .bind(i64::from(mode))
    .execute(&app.db)
    .await?;
    app.beatmaps.add_play(map.id, new.passed).await?;
    if new.passed {
        scoring::recalculate_stats(&app.db, &app.config.beatmaps, new.user_id, i64::from(mode)).await?;
    }
    let all_stats = crate::scoring::load_stats(&app.db, new.user_id).await?;
    let stats_after = all_stats[mode as usize].clone();
    for session in [app.online.stable(new.user_id as i32), app.online.lazer(new.user_id as i32)].into_iter().flatten() {
        session.state.lock().stats = all_stats.clone();
    }
    if let Some(session) = app.online.any(new.user_id as i32) {
        app.online.broadcast_stable(&shrine_bancho::server::user_stats(&session.stats()), None);
    }
    let new_best = personal_best(&app.db, &map.md5, mode, new.client, new.user_id, None).await?;
    Ok(Submitted { id, pp, previous_best, new_best, stats_before, stats_after })
}
