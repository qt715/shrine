//! lazer API: users, friends, beatmaps, search, rankings and startup endpoints.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use super::auth::BearerUser;
use super::json as j;
use crate::state::AppState;
use crate::{scoring, users};

fn not_found(what: &str) -> Response {
    (StatusCode::NOT_FOUND, Json(json!({"error": format!("{what} not found.")}))).into_response()
}

fn internal(e: anyhow::Error) -> Response {
    tracing::error!("lazer api failed: {e:#}");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Internal server error."}))).into_response()
}

async fn user_json(app: &AppState, user: &users::User, mode: Option<u8>) -> anyhow::Result<Value> {
    let stats = scoring::load_stats(&app.db, user.id).await?;
    Ok(j::user(app, user, &stats, mode.unwrap_or(0)))
}

pub async fn me(State(app): State<AppState>, user: BearerUser) -> Response {
    me_inner(&app, &user, None).await
}

pub async fn me_mode(State(app): State<AppState>, user: BearerUser, Path(mode): Path<String>) -> Response {
    me_inner(&app, &user, j::mode_from_name(&mode)).await
}

async fn me_inner(app: &AppState, user: &BearerUser, mode: Option<u8>) -> Response {
    let app = app.clone();
    match users::by_id(&app.db, i64::from(user.id)).await {
        Ok(Some(u)) => match user_json(&app, &u, mode).await {
            Ok(mut v) => {
                // A null verification method lets lazer go straight to Online.
                v["session_verification_method"] = Value::Null;
                Json(v).into_response()
            }
            Err(e) => internal(e),
        },
        Ok(None) => (StatusCode::UNAUTHORIZED, Json(json!({"error": "Unauthorized"}))).into_response(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize, Default)]
pub struct KeyQuery {
    key: Option<String>,
}

pub async fn get_user(State(app): State<AppState>, _user: BearerUser, Path(lookup): Path<String>, Query(q): Query<KeyQuery>) -> Response {
    get_user_inner(&app, &lookup, None, &q).await
}

pub async fn get_user_mode(
    State(app): State<AppState>,
    _user: BearerUser,
    Path((lookup, mode)): Path<(String, String)>,
    Query(q): Query<KeyQuery>,
) -> Response {
    get_user_inner(&app, &lookup, j::mode_from_name(&mode), &q).await
}

async fn get_user_inner(app: &AppState, lookup: &str, mode: Option<u8>, q: &KeyQuery) -> Response {
    let app = app.clone();
    let lookup = lookup.trim_start_matches('@');
    let by_id = q.key.as_deref() != Some("username") && lookup.chars().all(|c| c.is_ascii_digit());
    let user = if by_id {
        match lookup.parse() {
            Ok(id) => users::by_id(&app.db, id).await,
            Err(_) => Ok(None),
        }
    } else {
        users::by_name(&app.db, lookup).await
    };
    match user {
        Ok(Some(u)) => match user_json(&app, &u, mode).await {
            Ok(v) => Json(v).into_response(),
            Err(e) => internal(e),
        },
        Ok(None) => not_found("User"),
        Err(e) => internal(e),
    }
}

/// `users/lookup?ids[]=` and `users?ids[]=`: `{users: [...]}`.
pub async fn lookup_users(State(app): State<AppState>, _user: BearerUser, Query(q): Query<Vec<(String, String)>>) -> Response {
    let mut out = Vec::new();
    for (_, v) in q.iter().filter(|(k, _)| k == "ids[]" || k == "ids").take(50) {
        let found = match v.parse::<i64>() {
            Ok(id) => users::by_id(&app.db, id).await,
            Err(_) => users::by_name(&app.db, v.trim_start_matches('@')).await,
        };
        if let Ok(Some(u)) = found
            && let Ok(v) = user_json(&app, &u, None).await
        {
            out.push(v);
        }
    }
    Json(json!({"users": out})).into_response()
}

async fn relations(app: &AppState, user_id: i32) -> anyhow::Result<Vec<Value>> {
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT u.id, u.username, u.country FROM friends f JOIN users u ON u.id = f.friend_id WHERE f.user_id = ? ORDER BY u.username",
    )
    .bind(user_id)
    .fetch_all(&app.db)
    .await?;
    let mut out = Vec::new();
    for (id, name, country) in rows {
        let mutual: Option<(i64,)> = sqlx::query_as("SELECT 1 FROM friends WHERE user_id = ? AND friend_id = ?")
            .bind(id)
            .bind(user_id)
            .fetch_optional(&app.db)
            .await?;
        out.push(json!({
            "target_id": id,
            "relation_type": "friend",
            "mutual": mutual.is_some(),
            "target": j::compact_user(app, id, &name, &country),
        }));
    }
    Ok(out)
}

pub async fn friends(State(app): State<AppState>, user: BearerUser) -> Response {
    match relations(&app, user.id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
pub struct TargetQuery {
    target: i64,
}

pub async fn add_friend(State(app): State<AppState>, user: BearerUser, Query(q): Query<TargetQuery>) -> Response {
    if q.target == i64::from(user.id) || !matches!(users::by_id(&app.db, q.target).await, Ok(Some(_))) {
        return not_found("User");
    }
    if let Err(e) =
        sqlx::query("INSERT OR IGNORE INTO friends (user_id, friend_id) VALUES (?, ?)").bind(user.id).bind(q.target).execute(&app.db).await
    {
        return internal(e.into());
    }
    for s in [app.online.stable(user.id), app.online.lazer(user.id)].into_iter().flatten() {
        s.state.lock().friends.insert(q.target as i32);
    }
    match relations(&app, user.id).await {
        Ok(v) => Json(json!({"user_relation": v.into_iter().find(|r| r["target_id"] == q.target)})).into_response(),
        Err(e) => internal(e),
    }
}

pub async fn remove_friend(State(app): State<AppState>, user: BearerUser, Path(target): Path<i64>) -> Response {
    if let Err(e) = sqlx::query("DELETE FROM friends WHERE user_id = ? AND friend_id = ?").bind(user.id).bind(target).execute(&app.db).await
    {
        return internal(e.into());
    }
    for s in [app.online.stable(user.id), app.online.lazer(user.id)].into_iter().flatten() {
        s.state.lock().friends.remove(&(target as i32));
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
pub struct LookupQuery {
    id: Option<i64>,
    checksum: Option<String>,
    filename: Option<String>,
}

pub async fn beatmap_lookup(State(app): State<AppState>, _user: BearerUser, Query(q): Query<LookupQuery>) -> Response {
    let map = if let Some(md5) = q.checksum.as_deref().filter(|c| !c.is_empty()) {
        app.beatmaps.by_md5(md5).await
    } else if let Some(id) = q.id.filter(|id| *id > 0) {
        app.beatmaps.by_id(id).await
    } else if let Some(name) = q.filename.as_deref() {
        app.beatmaps.by_filename(name).await
    } else {
        Ok(None)
    };
    match map {
        Ok(Some(map)) => beatmap_response(&app, map.set_id, map.id).await,
        Ok(None) => not_found("Beatmap"),
        Err(e) => internal(e),
    }
}

pub async fn beatmap(State(app): State<AppState>, _user: BearerUser, Path(id): Path<i64>) -> Response {
    match app.beatmaps.by_id(id).await {
        Ok(Some(map)) => beatmap_response(&app, map.set_id, map.id).await,
        Ok(None) => not_found("Beatmap"),
        Err(e) => internal(e),
    }
}

async fn beatmap_response(app: &AppState, set_id: i64, id: i64) -> Response {
    match app.beatmaps.set_json(set_id).await {
        Ok(Some(set)) => match j::beatmap_with_set(&set, id) {
            Some(b) => Json(b).into_response(),
            None => not_found("Beatmap"),
        },
        Ok(None) => not_found("Beatmap"),
        Err(e) => internal(e),
    }
}

pub async fn beatmapset(State(app): State<AppState>, _user: BearerUser, Path(id): Path<String>) -> Response {
    let Ok(id) = id.parse::<i64>() else { return not_found("Beatmapset") };
    set_response(&app, id).await
}

#[derive(Deserialize)]
pub struct SetLookupQuery {
    beatmap_id: i64,
}

pub async fn beatmapset_lookup(State(app): State<AppState>, _user: BearerUser, Query(q): Query<SetLookupQuery>) -> Response {
    match app.beatmaps.by_id(q.beatmap_id).await {
        Ok(Some(map)) => set_response(&app, map.set_id).await,
        Ok(None) => not_found("Beatmapset"),
        Err(e) => internal(e),
    }
}

async fn set_response(app: &AppState, id: i64) -> Response {
    match app.beatmaps.set_json(id).await {
        Ok(Some(mut set)) => {
            j::normalise_set(&mut set);
            Json(set).into_response()
        }
        Ok(None) => not_found("Beatmapset"),
        Err(e) => internal(e),
    }
}

pub async fn search(State(app): State<AppState>, _user: BearerUser, Query(q): Query<Vec<(String, String)>>) -> Response {
    let get = |k: &str| q.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    let status = match get("s").unwrap_or("leaderboard") {
        "ranked" => Some(1),
        "qualified" => Some(3),
        "loved" => Some(4),
        "pending" => Some(0),
        "wip" => Some(-1),
        "graveyard" => Some(-2),
        // "leaderboard"/"any"/"favourites"/"mine": no status filter at the mirror.
        _ => None,
    };
    let mode = get("m").and_then(|m| m.parse().ok());
    let offset: i64 = get("cursor[offset]").and_then(|o| o.parse().ok()).unwrap_or(0);
    const PAGE: i64 = 50;
    match app.beatmaps.search(get("q").unwrap_or(""), status, mode, offset, PAGE).await {
        Ok(mut sets) => {
            for set in &mut sets {
                j::normalise_set(set);
            }
            let cursor = if sets.len() as i64 == PAGE { json!({"offset": offset + PAGE}) } else { Value::Null };
            Json(json!({"beatmapsets": sets, "total": offset + sets.len() as i64, "cursor": cursor})).into_response()
        }
        Err(e) => {
            tracing::warn!("lazer search failed: {e:#}");
            Json(json!({"beatmapsets": [], "total": 0, "cursor": null})).into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct DownloadQuery {
    #[serde(rename = "noVideo")]
    no_video: Option<String>,
}

pub async fn download(State(app): State<AppState>, _user: BearerUser, Path(id): Path<i64>, Query(q): Query<DownloadQuery>) -> Redirect {
    let no_video = q.no_video.is_some_and(|v| v == "1" || v == "true");
    Redirect::to(&app.beatmaps.download_url(id, no_video))
}

#[derive(Deserialize)]
pub struct RankingQuery {
    page: Option<i64>,
    country: Option<String>,
}

pub async fn rankings(
    State(app): State<AppState>,
    _user: BearerUser,
    Path((mode, kind)): Path<(String, String)>,
    Query(q): Query<RankingQuery>,
) -> Response {
    let Some(mode) = j::mode_from_name(&mode) else { return not_found("Ruleset") };
    let order = match kind.as_str() {
        "performance" => "s.pp DESC",
        "score" => "s.ranked_score DESC",
        _ => return Json(json!({"ranking": [], "cursor": null})).into_response(),
    };
    let page = q.page.unwrap_or(1).max(1);
    let country = q.country.as_deref().map(str::to_ascii_uppercase);
    let sql = format!(
        "SELECT u.id FROM user_stats s JOIN users u ON u.id = s.user_id
         WHERE s.mode = ? AND (u.privileges & 1) = 1 AND u.id != 1 AND (s.pp > 0 OR s.ranked_score > 0) AND (? IS NULL OR u.country = ?)
         ORDER BY {order} LIMIT 50 OFFSET ?"
    );
    let ids: Vec<(i64,)> = match sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(i64::from(mode))
        .bind(&country)
        .bind(&country)
        .bind((page - 1) * 50)
        .fetch_all(&app.db)
        .await
    {
        Ok(r) => r,
        Err(e) => return internal(e.into()),
    };
    let mut ranking = Vec::new();
    for (id,) in ids {
        if let Ok(Some(u)) = users::by_id(&app.db, id).await
            && let Ok(stats) = scoring::load_stats(&app.db, id).await
        {
            let mut entry = j::statistics(&stats[mode as usize]);
            entry["user"] = j::compact_user(&app, u.id, &u.username, &u.country);
            ranking.push(entry);
        }
    }
    let cursor = if ranking.len() == 50 { json!({"page": page + 1}) } else { Value::Null };
    Json(json!({"ranking": ranking, "cursor": cursor, "total": ranking.len()})).into_response()
}

pub async fn seasonal_backgrounds() -> Json<Value> {
    Json(json!({"ends_at": "2000-01-01T00:00:00Z", "backgrounds": []}))
}

pub async fn favourites() -> Json<Value> {
    Json(json!({"beatmapset_ids": []}))
}

pub async fn empty_list() -> Json<Value> {
    Json(json!([]))
}
