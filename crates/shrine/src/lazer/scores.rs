//! lazer leaderboards, solo score submission and replay download.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::Result;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use super::auth::BearerUser;
use super::json as j;
use crate::fastjson::Json;
use crate::replay::{self, Frame};
use crate::scores::{self, LAZER, NewScore, Scope};
use crate::scoring::{self, Hits};
use crate::state::AppState;
use crate::web::form::FormFields;

/// Frames recorded by the spectator hub for a token whose score has not
/// been submitted yet (the two can arrive in either order).
pub struct PendingReplay {
    pub user_id: i32,
    pub frames: Vec<Frame>,
    pub created: Instant,
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

fn internal(e: anyhow::Error) -> Response {
    tracing::error!("lazer score endpoint failed: {e:#}");
    error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error.")
}

pub async fn leaderboard(
    State(app): State<AppState>,
    user: BearerUser,
    Path(beatmap_id): Path<i64>,
    Query(q): Query<Vec<(String, String)>>,
) -> Response {
    let get = |k: &str| q.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    let mode = get("mode").and_then(j::mode_from_name);
    let mods: Vec<&str> = q.iter().filter(|(k, _)| k == "mods[]").map(|(_, v)| v.as_str()).collect();
    let map = match app.beatmaps.by_id(beatmap_id).await {
        Ok(Some(m)) => m,
        Ok(None) => return error(StatusCode::NOT_FOUND, "Beatmap not found."),
        Err(e) => return internal(e),
    };
    let mode = mode.unwrap_or(map.mode as u8);
    let empty = Json(json!({"score_count": 0, "scores": [], "user_score": null})).into_response();
    if !map.has_leaderboard() {
        return empty;
    }
    let me = match crate::users::by_id(&app.db, i64::from(user.id)).await {
        Ok(Some(u)) => u,
        _ => return empty,
    };
    let scope = match get("type") {
        Some("friend") => Scope::Friends(me.id),
        Some("country") => Scope::Country(me.country.clone()),
        _ if !mods.is_empty() => {
            let list: Value = mods.iter().filter(|m| **m != "NM").map(|m| json!({"acronym": m})).collect();
            Scope::Mods(scoring::legacy_bits(&list))
        }
        _ => Scope::Global,
    };
    let limit = get("limit").and_then(|l| l.parse().ok()).unwrap_or(50).clamp(1, 100);
    let pb_mods = if let Scope::Mods(m) = scope { Some(m) } else { None };
    let (rows, pb) = {
        let mut conn = match app.db.acquire().await {
            Ok(c) => c,
            Err(e) => return internal(e.into()),
        };
        let rows = match scores::leaderboard_conn(&app, &mut conn, &map.md5, mode, LAZER, &scope, limit).await {
            Ok(r) => r,
            Err(e) => return internal(e),
        };
        let pb = scores::personal_best_conn(&app, &mut conn, &map.md5, mode, LAZER, me.id, pb_mods).await.ok().flatten();
        (rows, pb)
    };
    let base = crate::web::base_url(&app.config);
    #[derive(serde::Serialize)]
    struct UserScore<'a> {
        position: i64,
        score: j::ScoreJson<'a>,
    }
    #[derive(serde::Serialize)]
    struct Leaderboard<'a> {
        score_count: usize,
        scores: Vec<j::ScoreJson<'a>>,
        user_score: Option<UserScore<'a>>,
    }
    let scores: Vec<_> = rows.iter().map(|r| j::score_json(&app, &base, r)).collect();
    Json(Leaderboard {
        score_count: scores.len(),
        scores,
        user_score: pb.as_ref().map(|(s, pos)| UserScore { position: *pos, score: j::score_json(&app, &base, s) }),
    })
    .into_response()
}

pub async fn create_token(State(app): State<AppState>, user: BearerUser, Path(beatmap_id): Path<i64>, form: FormFields) -> Response {
    let ruleset: i64 = form.text("ruleset_id").and_then(|v| v.parse().ok()).unwrap_or(0);
    if !(0..=3).contains(&ruleset) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "Unsupported ruleset.");
    }
    let map = match app.beatmaps.by_id(beatmap_id).await {
        Ok(Some(m)) => m,
        Ok(None) => return error(StatusCode::NOT_FOUND, "Beatmap not found."),
        Err(e) => return internal(e),
    };
    if let Some(hash) = form.text("beatmap_hash")
        && !hash.eq_ignore_ascii_case(&map.md5)
    {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "invalid or missing beatmap_hash");
    }
    let id = sqlx::query("INSERT INTO score_tokens (user_id, beatmap_id, ruleset_id, created_at) VALUES (?, ?, ?, ?)")
        .bind(user.id)
        .bind(beatmap_id)
        .bind(ruleset)
        .bind(crate::online::now())
        .execute(&app.db)
        .await;
    match id {
        Ok(r) => Json(json!({"id": r.last_insert_rowid()})).into_response(),
        Err(e) => internal(e.into()),
    }
}

#[derive(Deserialize)]
pub struct Submission {
    ruleset_id: u8,
    passed: bool,
    total_score: i64,
    accuracy: f64,
    max_combo: i64,
    rank: String,
    #[serde(default)]
    mods: Value,
    #[serde(default)]
    statistics: HashMap<String, u32>,
    #[serde(default)]
    maximum_statistics: HashMap<String, u32>,
}

pub async fn submit(
    State(app): State<AppState>,
    user: BearerUser,
    Path((beatmap_id, token)): Path<(i64, i64)>,
    Json(sub): Json<Submission>,
) -> Response {
    match submit_inner(&app, &user, beatmap_id, token, sub).await {
        Ok(resp) => resp,
        Err(e) => internal(e),
    }
}

async fn submit_inner(app: &AppState, user: &BearerUser, beatmap_id: i64, token: i64, sub: Submission) -> Result<Response> {
    let row: Option<(i64, i64, i64, Option<i64>, i64)> =
        sqlx::query_as("SELECT user_id, beatmap_id, ruleset_id, score_id, created_at FROM score_tokens WHERE id = ?")
            .bind(token)
            .fetch_optional(&app.db)
            .await?;
    let Some((token_user, token_map, ruleset, existing, created_at)) = row else {
        return Ok(error(StatusCode::NOT_FOUND, "invalid token"));
    };
    if token_user != i64::from(user.id) || token_map != beatmap_id || ruleset != i64::from(sub.ruleset_id) {
        return Ok(error(StatusCode::FORBIDDEN, "invalid token"));
    }
    if let Some(score_id) = existing {
        return Ok(Json(json!({"id": score_id, "position": Value::Null})).into_response());
    }
    let Some(map) = app.beatmaps.by_id(beatmap_id).await? else {
        return Ok(error(StatusCode::NOT_FOUND, "Beatmap not found."));
    };
    let mode = sub.ruleset_id.min(3);
    let mods = if sub.mods.is_array() { sub.mods.clone() } else { json!([]) };
    let hits = Hits::from_lazer_statistics(mode, &sub.statistics);
    let grade = if sub.passed { sub.rank.clone() } else { "F".to_owned() };
    let legacy_mods = scoring::legacy_bits(&mods);
    let new = NewScore {
        user_id: i64::from(user.id),
        mode,
        client: LAZER,
        score: sub.total_score,
        max_combo: sub.max_combo,
        hits,
        mods: legacy_mods,
        mods_json: Some(mods.clone()),
        statistics: Some(sub.statistics),
        max_statistics: Some(sub.maximum_statistics),
        accuracy: sub.accuracy,
        grade,
        perfect: false,
        passed: sub.passed,
        unranked: !scoring::lazer_mods_ranked(&mods, app.config.beatmaps.rank_custom_rates),
        client_version: "lazer".into(),
        checksum: None,
        started_at: Some(created_at),
        playtime: if sub.passed { map.total_length } else { (crate::online::now() - created_at).clamp(0, map.total_length) },
    };
    let result = scores::submit(app, &map, new, None, false).await?;
    sqlx::query("UPDATE score_tokens SET score_id = ? WHERE id = ?").bind(result.id).bind(token).execute(&app.db).await?;
    tracing::info!(user = %user.username, map = map.id, score = sub.total_score, pp = result.pp, passed = sub.passed, "lazer score submitted");

    if let Some((_, pending)) = app.lazer.replays.remove(&token)
        && pending.user_id == user.id
    {
        write_replay(app, result.id, &pending.frames).await?;
    }
    let position = result.new_best.as_ref().filter(|(best, _)| best.id == result.id).map(|(_, pos)| *pos);
    Ok(Json(json!({
        "id": result.id,
        "position": position,
        "rank": sub.rank,
        "pp": if result.pp > 0.0 { json!(result.pp) } else { Value::Null },
        "passed": sub.passed,
        "ruleset_id": mode,
        "beatmap_id": beatmap_id,
    }))
    .into_response())
}

async fn write_replay(app: &AppState, score_id: i64, frames: &[Frame]) -> Result<()> {
    let Some(score) = scores::by_id(&app.db, score_id).await? else { return Ok(()) };
    if !score.passed {
        return Ok(());
    }
    let offset = match app.beatmaps.by_id(score.beatmap_id).await? {
        Some(map) => match app.beatmaps.osu_file(&map).await {
            Ok(path) => replay::lazer_frame_offset(&path).await,
            Err(_) => 0.0,
        },
        None => 0.0,
    };
    let compressed = replay::compress_frames(frames, offset)?;
    tokio::fs::write(scores::replay_path(app, score_id), replay::build_osr(&score, &compressed)?).await?;
    sqlx::query("UPDATE scores SET has_replay = 1 WHERE id = ?").bind(score_id).execute(&app.db).await?;
    Ok(())
}

/// Called by the spectator hub when a play ends.
pub async fn attach_replay(app: &AppState, user_id: i32, token: i64, frames: Vec<Frame>) -> Result<()> {
    let row: Option<(i64, Option<i64>)> =
        sqlx::query_as("SELECT user_id, score_id FROM score_tokens WHERE id = ?").bind(token).fetch_optional(&app.db).await?;
    match row {
        Some((owner, Some(score_id))) if owner == i64::from(user_id) => write_replay(app, score_id, &frames).await,
        Some((owner, None)) if owner == i64::from(user_id) => {
            // Score not submitted yet; drop stale entries while we are here.
            app.lazer.replays.retain(|_, p| p.created.elapsed() < Duration::from_secs(600));
            app.lazer.replays.insert(token, PendingReplay { user_id, frames, created: Instant::now() });
            Ok(())
        }
        _ => Ok(()),
    }
}

pub async fn download_replay(State(app): State<AppState>, _user: BearerUser, Path(score_id): Path<i64>) -> Response {
    let Ok(Some(score)) = scores::by_id(&app.db, score_id).await else { return error(StatusCode::NOT_FOUND, "Score not found.") };
    let osr = match scores::replay_bytes(&app, &score).await {
        Ok(Some(data)) => data,
        Ok(None) => return error(StatusCode::NOT_FOUND, "Replay not found."),
        Err(e) => return internal(e),
    };
    (
        [
            (header::CONTENT_TYPE, "application/x-osu-replay"),
            (header::CONTENT_DISPOSITION, &format!("attachment; filename=\"{score_id}.osr\"")),
        ],
        osr,
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct UserScoresQuery {
    #[serde(default)]
    offset: i64,
    #[serde(default = "default_limit")]
    limit: i64,
    mode: Option<String>,
    include_fails: Option<u8>,
}

fn default_limit() -> i64 {
    10
}

pub async fn user_scores(
    State(app): State<AppState>,
    _user: BearerUser,
    Path((user_id, kind)): Path<(i64, String)>,
    Query(q): Query<UserScoresQuery>,
) -> Response {
    let mode = q.mode.as_deref().and_then(j::mode_from_name).unwrap_or(0);
    let limit = q.limit.clamp(1, 100);
    let offset = q.offset.max(0);
    // "Recent Plays (24h)" includes fails, as on osu!. lazer never sends
    // `include_fails`, so only an explicit `include_fails=0` hides them.
    let rows: Result<Vec<scores::ScoreRow>, sqlx::Error> = match kind.as_str() {
        "recent" => {
            let since = crate::online::now() - 86_400;
            let sql = if q.include_fails != Some(0) {
                "SELECT s.*, u.username, u.country FROM scores s JOIN users u ON u.id = s.user_id
                 WHERE s.user_id = ? AND s.mode = ? AND s.created_at > ? ORDER BY s.id DESC LIMIT ? OFFSET ?"
            } else {
                "SELECT s.*, u.username, u.country FROM scores s JOIN users u ON u.id = s.user_id
                 WHERE s.user_id = ? AND s.mode = ? AND s.passed = 1 AND s.created_at > ? ORDER BY s.id DESC LIMIT ? OFFSET ?"
            };
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(user_id)
                .bind(i64::from(mode))
                .bind(since)
                .bind(limit)
                .bind(offset)
                .fetch_all(&app.db)
                .await
        }
        "best" => {
            sqlx::query_as(
                "SELECT s.*, u.username, u.country
                 FROM user_best_pp bp
                 JOIN scores s ON s.id = bp.score_id
                 JOIN users u ON u.id = s.user_id
                 WHERE bp.user_id = ? AND bp.mode = ?
                 ORDER BY bp.pp DESC, s.score DESC, s.id DESC
                 LIMIT ? OFFSET ?",
            )
            .bind(user_id)
            .bind(i64::from(mode))
            .bind(limit)
            .bind(offset)
            .fetch_all(&app.db)
            .await
        }
        "firsts" => {
            sqlx::query_as(
                "SELECT s.*, u.username, u.country
                 FROM map_firsts f
                 JOIN scores s ON s.id = f.score_id
                 JOIN users u ON u.id = s.user_id
                 WHERE f.user_id = ? AND f.mode = ? AND f.client = 'lazer'
                 ORDER BY s.pp DESC, s.score DESC, s.id DESC
                 LIMIT ? OFFSET ?",
            )
            .bind(user_id)
            .bind(i64::from(mode))
            .bind(limit)
            .bind(offset)
            .fetch_all(&app.db)
            .await
        }
        "pinned" => {
            sqlx::query_as(
                "SELECT s.*, u.username, u.country
                 FROM lazer_pins p
                 JOIN scores s ON s.id = p.score_id
                 JOIN users u ON u.id = s.user_id
                 WHERE p.user_id = ? AND s.user_id = ? AND s.mode = ?
                 ORDER BY s.pp DESC, s.score DESC, s.id DESC
                 LIMIT ? OFFSET ?",
            )
            .bind(user_id)
            .bind(user_id)
            .bind(i64::from(mode))
            .bind(limit)
            .bind(offset)
            .fetch_all(&app.db)
            .await
        }
        _ => return error(StatusCode::BAD_REQUEST, "Unknown score type."),
    };
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return internal(e.into()),
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut v = j::score(&app, row);
        // `beatmap` must precede `beatmapset` for lazer's deserializer.
        if let Ok(Some(map)) = app.beatmaps.by_id(row.beatmap_id).await
            && let Ok(Some(set)) = app.beatmaps.set_json(map.set_id).await
            && let Some(mut b) = j::beatmap_with_set(&set, map.id)
        {
            let set = b.as_object_mut().and_then(|o| o.remove("beatmapset"));
            v["beatmap"] = b;
            if let Some(set) = set {
                v["beatmapset"] = set;
            }
        }
        out.push(v);
    }
    Json(Value::Array(out)).into_response()
}
