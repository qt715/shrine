//! osu-web room listings, asynchronous playlists and multiplayer scores.

use anyhow::{Result, ensure};
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use super::auth::BearerUser;
use super::json as j;
use crate::fastjson::Json;
use crate::signalr::multiplayer::{
    self as mp,
    model::{Item, Room, Settings},
};
use crate::state::AppState;
use crate::web::form::FormFields;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v2/rooms", get(list).post(create))
        .route("/api/v2/rooms/{room}", get(show))
        .route("/api/v2/rooms/{room}/users/{user}", put(join).delete(part))
        .route("/api/v2/rooms/{room}/leaderboard", get(leaderboard))
        .route("/api/v2/rooms/{room}/playlist/{item}/scores", get(index_scores).post(create_token))
        .route("/api/v2/rooms/{room}/playlist/{item}/scores/{score}", get(show_score).put(submit))
        .route("/api/v2/rooms/{room}/playlist/{item}/scores/users/{user}", get(user_score))
}
fn response(result: Result<Value>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => {
            tracing::warn!(%error, "lazer room request");
            (StatusCode::BAD_REQUEST, Json(json!({"error": error.to_string()}))).into_response()
        }
    }
}
async fn load(app: &AppState, id: i64) -> Result<Room> {
    if let Some(room) = app.lazer.multiplayer.rooms.lock().await.get(&id).cloned() {
        return Ok(room);
    }
    let data: Option<String> = sqlx::query_scalar("SELECT data FROM lazer_rooms WHERE id = ?").bind(id).fetch_optional(&app.db).await?;
    Ok(serde_json::from_str(&data.ok_or_else(|| anyhow::anyhow!("Room not found"))?)?)
}
async fn user_json(app: &AppState, id: i32) -> Result<Value> {
    let user: Option<(String, String)> =
        sqlx::query_as("SELECT username, country FROM users WHERE id = ?").bind(id).fetch_optional(&app.db).await?;
    let (name, country) = user.ok_or_else(|| anyhow::anyhow!("User not found"))?;
    Ok(j::compact_user(app, id.into(), &name, &country))
}
async fn item_json(app: &AppState, item: &Item) -> Result<Value> {
    let mut beatmap = Value::Null;
    if let Some(map) = app.beatmaps.by_id(item.map).await?
        && let Some(mut set) = app.beatmaps.set_json(map.set_id).await?
    {
        j::normalise_set(&mut set);
        beatmap = j::beatmap_with_set(&set, item.map).unwrap_or(Value::Null);
    }
    Ok(
        json!({"id":item.id,"owner_id":item.owner,"ruleset_id":item.ruleset,"beatmap_id":item.map,"beatmap":beatmap,"expired":item.expired,"playlist_order":item.order,"played_at":item.played.map(j::iso),"allowed_mods":item.allowed,"required_mods":item.required,"freestyle":item.freestyle}),
    )
}
async fn aggregate(app: &AppState, room: i64, user: i32) -> Result<Value> {
    let rows: Vec<(i64, i64, i64)> = sqlx::query_as("SELECT r.item_id, COUNT(*), MAX(s.passed) FROM lazer_room_scores r JOIN scores s ON s.id = r.score_id WHERE r.room_id = ? AND s.user_id = ? GROUP BY r.item_id").bind(room).bind(user).fetch_all(&app.db).await?;
    Ok(
        json!({"playlist_item_attempts": rows.into_iter().map(|(id, attempts, passed)| json!({"id":id,"attempts":attempts,"passed":passed != 0})).collect::<Vec<_>>()}),
    )
}
async fn room_json(app: &AppState, room: &Room, user: i32) -> Result<Value> {
    let mut playlist = Vec::new();
    for item in &room.playlist {
        playlist.push(item_json(app, item).await?);
    }
    let mut recent = Vec::new();
    for &id in room.participants.iter().rev().take(10) {
        recent.push(user_json(app, id).await?);
    }
    let current = playlist.iter().find(|i| i["id"] == room.settings.item).cloned();
    let stars = room.playlist.iter().map(|i| i.stars);
    let min = stars.clone().reduce(f64::min).unwrap_or_default();
    let max = stars.reduce(f64::max).unwrap_or_default();
    let rulesets: std::collections::BTreeSet<_> = room.playlist.iter().map(|i| i.ruleset).collect();
    let kind = ["playlists", "head_to_head", "team_versus", "matchmaking", "ranked_play"]
        .get(room.settings.kind as usize)
        .copied()
        .unwrap_or("head_to_head");
    Ok(json!({
        "id":room.id,"name":room.settings.name,"description":room.description,"has_password":!room.settings.password.is_empty(),"host":user_json(app, room.host).await?,
        "category":"normal","type":kind,"queue_mode":(["host_only","all_players","all_players_round_robin"][room.settings.queue as usize]),
        "starts_at":j::iso(room.starts),"ends_at":room.ends.map(j::iso),"duration":room.ends.map(|e| (e-room.starts)/60),"status":if room.state == 3 { "ended" } else if room.state == 0 { "idle" } else { "playing" },
        "participant_count":if room.category == "realtime" { room.users.len() } else { room.participants.len() },"max_participants":room.settings.max,"recent_participants":recent,
        "playlist":playlist,"current_playlist_item":current,"playlist_item_stats":{"count_active":room.playlist.iter().filter(|i| !i.expired).count(),"count_total":room.playlist.len(),"ruleset_ids":rulesets},
        "difficulty_range":{"min":min,"max":max},"channel_id":room.channel,"auto_skip":room.settings.auto_skip,"auto_start_duration":room.settings.auto_start/10_000_000,
        "current_user_score":aggregate(app, room.id, user).await?,"max_attempts":Value::Null,"pinned":false
    }))
}
async fn list(State(app): State<AppState>, user: BearerUser, Query(q): Query<BTreeMap<String, String>>) -> Response {
    response(
        async {
            let data: Vec<(i64, String)> =
                sqlx::query_as("SELECT id, data FROM lazer_rooms ORDER BY id DESC LIMIT 200").fetch_all(&app.db).await?;
            let mut output = Vec::new();
            for (id, data) in data {
                let live = app.lazer.multiplayer.rooms.lock().await.get(&id).cloned();
                let room = match live.map(Ok).unwrap_or_else(|| serde_json::from_str::<Room>(&data)) {
                    Ok(room) => room,
                    // One unreadable row (e.g. stored by an older build) must not empty the whole lounge.
                    Err(error) => {
                        tracing::warn!(%error, room = id, "skipping unreadable lazer room");
                        continue;
                    }
                };
                let ended = room.state == 3 || room.ends.is_some_and(|end| end <= crate::online::now());
                let include = match q.get("mode").map(String::as_str) {
                    Some("ended") => ended,
                    Some("owned") => room.host == user.id,
                    Some("participated") => room.participants.contains(&user.id),
                    _ => !ended,
                };
                if !include {
                    continue;
                }
                if let Some(category) = q.get("category")
                    && ((category == "realtime") != (room.category == "realtime"))
                {
                    continue;
                }
                if let Some(status) = q.get("status")
                    && ((status == "playing") != (room.state == 1 || room.state == 2))
                {
                    continue;
                }
                output.push(room_json(&app, &room, user.id).await?);
            }
            Ok(json!(output))
        }
        .await,
    )
}
async fn show(State(app): State<AppState>, user: BearerUser, Path(id): Path<i64>) -> Response {
    response(async { room_json(&app, &load(&app, id).await?, user.id).await }.await)
}
async fn create(State(app): State<AppState>, user: BearerUser, Json(body): Json<Value>) -> Response {
    response(
        async {
            let playlist = body["playlist"].as_array().ok_or_else(|| anyhow::anyhow!("Playlist is required"))?;
            ensure!(!playlist.is_empty() && playlist.len() <= 50, "A playlist requires 1–50 items");
            let mut items = Vec::new();
            for item in playlist {
                items.push(Item {
                    id: 0,
                    owner: user.id,
                    map: item["beatmap_id"].as_i64().or_else(|| item["beatmap"]["id"].as_i64()).unwrap_or_default(),
                    checksum: String::new(),
                    ruleset: item["ruleset_id"].as_i64().unwrap_or_default(),
                    required: item["required_mods"].as_array().map(|v| json!(v)).unwrap_or(json!([])),
                    allowed: item["allowed_mods"].as_array().map(|v| json!(v)).unwrap_or(json!([])),
                    expired: false,
                    order: 0,
                    played: None,
                    stars: 0.0,
                    freestyle: item["freestyle"].as_bool().unwrap_or(false),
                });
            }
            let settings = Settings {
                name: body["name"].as_str().unwrap_or("Unnamed playlist").into(),
                item: 0,
                password: body["password"].as_str().unwrap_or_default().into(),
                kind: 0,
                queue: 0,
                auto_start: 0,
                auto_skip: false,
                max: None,
            };
            let mut room = mp::create(&app, Room::new(settings, items, user.id, "normal".into())).await?;
            room.description = body["description"].as_str().unwrap_or_default().into();
            let duration = body["duration"].as_i64().unwrap_or(1440).clamp(1, 525600);
            room.ends = Some(crate::online::now() + duration * 60);
            room.participants.insert(user.id);
            mp::persist(&app, &room).await?;
            let value = room_json(&app, &room, user.id).await?;
            app.lazer.multiplayer.rooms.lock().await.insert(room.id, room);
            Ok(value)
        }
        .await,
    )
}
async fn join(
    State(app): State<AppState>,
    user: BearerUser,
    Path((room_id, target)): Path<(i64, i32)>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    response(
        async {
            ensure!(target == user.id, "Cannot join as another user");
            let mut room = load(&app, room_id).await?;
            ensure!(room.category != "realtime", "Join realtime rooms through the multiplayer hub");
            ensure!(room.ends.is_none_or(|e| e > crate::online::now()), "Playlist has ended");
            ensure!(room.settings.password == q.get("password").map(String::as_str).unwrap_or_default(), "Incorrect password");
            room.participants.insert(user.id);
            mp::persist(&app, &room).await?;
            let value = room_json(&app, &room, user.id).await?;
            app.lazer.multiplayer.rooms.lock().await.insert(room_id, room);
            Ok(value)
        }
        .await,
    )
}
async fn part(State(app): State<AppState>, user: BearerUser, Path((room_id, target)): Path<(i64, i32)>) -> Response {
    response(
        async {
            ensure!(target == user.id, "Cannot part as another user");
            let mut room = load(&app, room_id).await?;
            ensure!(room.category != "realtime", "Part realtime rooms through the multiplayer hub");
            room.participants.remove(&user.id);
            mp::persist(&app, &room).await?;
            app.lazer.multiplayer.rooms.lock().await.insert(room_id, room);
            Ok(json!({}))
        }
        .await,
    )
}
async fn create_token(
    State(app): State<AppState>,
    user: BearerUser,
    Path((room_id, item_id)): Path<(i64, i64)>,
    form: FormFields,
) -> Response {
    response(
        async {
            let room = load(&app, room_id).await?;
            ensure!(room.participants.contains(&user.id), "Join the room first");
            let item = room.playlist.iter().find(|i| i.id == item_id).ok_or_else(|| anyhow::anyhow!("Playlist item not found"))?;
            ensure!(!item.expired, "Playlist item has expired");
            let map_id = form.text("beatmap_id").and_then(|v| v.parse().ok()).unwrap_or(item.map);
            let ruleset = form.text("ruleset_id").and_then(|v| v.parse().ok()).unwrap_or(item.ruleset);
            ensure!(item.freestyle || (map_id == item.map && ruleset == item.ruleset), "Incorrect beatmap or ruleset");
            ensure!((0..=3).contains(&ruleset), "Unsupported ruleset");
            let map = app.beatmaps.by_id(map_id).await?.ok_or_else(|| anyhow::anyhow!("Beatmap not found"))?;
            ensure!(form.text("beatmap_hash").is_none_or(|hash| hash.eq_ignore_ascii_case(&map.md5)), "Beatmap checksum mismatch");
            let mut tx = app.db.begin().await?;
            let token = sqlx::query("INSERT INTO score_tokens (user_id, beatmap_id, ruleset_id, created_at) VALUES (?, ?, ?, ?)")
                .bind(user.id)
                .bind(map_id)
                .bind(ruleset)
                .bind(crate::online::now())
                .execute(&mut *tx)
                .await?
                .last_insert_rowid();
            sqlx::query("INSERT INTO lazer_room_scores (token_id, room_id, item_id) VALUES (?, ?, ?)")
                .bind(token)
                .bind(room_id)
                .bind(item_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(json!({"id":token}))
        }
        .await,
    )
}
async fn submit(
    State(app): State<AppState>,
    user: BearerUser,
    Path((room, item, token)): Path<(i64, i64, i64)>,
    Json(body): Json<super::scores::Submission>,
) -> Response {
    let result = async {
        let map: Option<i64> = sqlx::query_scalar("SELECT t.beatmap_id FROM score_tokens t JOIN lazer_room_scores r ON r.token_id = t.id WHERE t.id = ? AND r.room_id = ? AND r.item_id = ? AND t.user_id = ?").bind(token).bind(room).bind(item).bind(user.id).fetch_optional(&app.db).await?;
        let map = map.ok_or_else(|| anyhow::anyhow!("Invalid room score token"))?;
        let response = super::scores::submit(State(app.clone()), user, Path((map, token)), Json(body)).await;
        let status = response.status();
        let data = axum::body::to_bytes(response.into_body(), 1024 * 1024).await?;
        let value: Value = serde_json::from_slice(&data)?;
        ensure!(status.is_success(), "{}", value["error"].as_str().unwrap_or("Score submission failed"));
        let id = value["id"].as_i64().ok_or_else(|| anyhow::anyhow!("Score submission returned no id"))?;
        sqlx::query("UPDATE lazer_room_scores SET score_id = ? WHERE token_id = ?").bind(id).bind(token).execute(&app.db).await?;
        score_json(&app, room, item, id).await
    }.await;
    response(result)
}
async fn score_json(app: &AppState, room: i64, item: i64, id: i64) -> Result<Value> {
    let linked: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM lazer_room_scores WHERE room_id = ? AND item_id = ? AND score_id = ?")
        .bind(room)
        .bind(item)
        .bind(id)
        .fetch_one(&app.db)
        .await?;
    ensure!(linked > 0, "Score not found in playlist");
    let score = crate::scores::by_id(&app.db, id).await?.ok_or_else(|| anyhow::anyhow!("Score not found"))?;
    let mut value = j::score(app, &score);
    let ahead: i64 = sqlx::query_scalar("SELECT COUNT(DISTINCT s.user_id) FROM lazer_room_scores r JOIN scores s ON s.id = r.score_id WHERE r.room_id = ? AND r.item_id = ? AND s.score > ?").bind(room).bind(item).bind(score.score).fetch_one(&app.db).await?;
    value["position"] = json!(ahead + 1);
    Ok(value)
}
async fn show_score(State(app): State<AppState>, _user: BearerUser, Path((room, item, score)): Path<(i64, i64, i64)>) -> Response {
    response(score_json(&app, room, item, score).await)
}
async fn user_score(State(app): State<AppState>, _user: BearerUser, Path((room, item, user)): Path<(i64, i64, i32)>) -> Response {
    response(async {
        let id: Option<i64> = sqlx::query_scalar("SELECT s.id FROM scores s JOIN lazer_room_scores r ON r.score_id = s.id WHERE r.room_id = ? AND r.item_id = ? AND s.user_id = ? ORDER BY s.score DESC LIMIT 1").bind(room).bind(item).bind(user).fetch_optional(&app.db).await?;
        match id { Some(id) => score_json(&app, room, item, id).await, None => Ok(Value::Null) }
    }.await)
}
async fn index_scores(
    State(app): State<AppState>,
    user: BearerUser,
    Path((room, item)): Path<(i64, i64)>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    response(async {
        let offset = q.get("cursor[page]").and_then(|s| s.parse::<i64>().ok()).unwrap_or(0).max(0);
        let ids: Vec<i64> = sqlx::query_scalar("SELECT s.id FROM scores s JOIN lazer_room_scores r ON r.score_id = s.id WHERE r.room_id = ? AND r.item_id = ? AND s.id = (SELECT s2.id FROM scores s2 JOIN lazer_room_scores r2 ON r2.score_id = s2.id WHERE r2.room_id = r.room_id AND r2.item_id = r.item_id AND s2.user_id = s.user_id ORDER BY s2.score DESC, s2.id ASC LIMIT 1) ORDER BY s.score DESC, s.id ASC LIMIT 51 OFFSET ?").bind(room).bind(item).bind(offset*50).fetch_all(&app.db).await?;
        let more = ids.len() > 50;
        let mut scores = Vec::new();
        let mut own = Value::Null;
        for id in ids.into_iter().take(50) { let score = score_json(&app, room, item, id).await?; if score["user_id"] == user.id { own = score.clone(); } scores.push(score); }
        if own.is_null() {
            let id: Option<i64> = sqlx::query_scalar("SELECT s.id FROM scores s JOIN lazer_room_scores r ON r.score_id = s.id WHERE r.room_id = ? AND r.item_id = ? AND s.user_id = ? ORDER BY s.score DESC LIMIT 1").bind(room).bind(item).bind(user.id).fetch_optional(&app.db).await?;
            if let Some(id) = id { own = score_json(&app, room, item, id).await?; }
        }
        Ok(json!({"scores":scores,"user_score":own,"params":{"limit":50,"sort":"score_desc"},"cursor":if more { json!({"page":offset+1}) } else { Value::Null }}))
    }.await)
}
async fn leaderboard(State(app): State<AppState>, user: BearerUser, Path(room): Path<i64>) -> Response {
    response(async {
        let rows: Vec<(i32, i64, f64, i64)> = sqlx::query_as("SELECT user_id, SUM(best), AVG(accuracy), COUNT(*) FROM (SELECT s.user_id, r.item_id, MAX(s.score) AS best, MAX(s.accuracy) AS accuracy FROM scores s JOIN lazer_room_scores r ON r.score_id = s.id WHERE r.room_id = ? GROUP BY s.user_id, r.item_id) GROUP BY user_id ORDER BY SUM(best) DESC").bind(room).fetch_all(&app.db).await?;
        let mut scores = Vec::new();
        let mut own = Value::Null;
        for (index, (id, total, accuracy, completed)) in rows.into_iter().enumerate() {
            let value = json!({"user":user_json(&app,id).await?,"user_id":id,"position":index+1,"total_score":total,"accuracy":accuracy,"completed":completed,"attempts":completed,"playlist_item_attempts":aggregate(&app,room,id).await?["playlist_item_attempts"]});
            if id == user.id { own = value.clone(); }
            scores.push(value);
        }
        Ok(json!({"leaderboard":scores,"user_score":own}))
    }.await)
}
