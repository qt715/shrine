//! Non-room browsing and account content. Public upstream requests never carry Shrine credentials.
mod comments;
mod media;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{auth::BearerUser, json as j};
use crate::{state::AppState, users, web::form::FormFields};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/media-url", get(media::proxy))
        .route("/api/v2/me/", get(super::api::me))
        .route("/api/v2/users/", get(super::api::lookup_users))
        .route("/api/v2/users/lookup/", get(super::api::lookup_users))
        .route("/api/v2/users/{id}/", get(super::api::get_user))
        .route("/api/v2/users/{id}/recent_activity", get(empty))
        .route("/api/v2/users/{id}/kudosu", get(empty))
        .route("/api/v2/users/{id}/beatmapsets/{kind}", get(user_sets))
        .route("/api/v2/me/beatmapset-favourites", get(favourites))
        .route("/api/v2/beatmapsets/{id}/favourites", post(favourite))
        .route("/api/v2/blocks", get(blocks).post(block))
        .route("/api/v2/blocks/{id}", axum::routing::delete(unblock))
        .route("/api/v2/me/options", put(options))
        .route("/api/v2/reports", post(report))
        .route("/api/v2/beatmaps/{id}/tags/{tag}", put(tag_add).delete(tag_remove))
        .route("/api/v2/beatmaps", get(beatmaps))
        .route("/api/v2/beatmaps/", get(beatmaps))
        .route("/api/v2/search", get(search_users))
        .route("/api/v2/rankings/kudosu", get(kudosu_rankings))
        .route("/api/v2/news", get(public))
        .route("/api/v2/beatmaps/{id}/scores/users/{user}", get(user_map_score))
        .route("/api/v2/beatmaps/{id}/scores/users/{user}/all", get(user_map_scores))
        .route("/api/v2/scores/{id}/pin", put(pin).delete(unpin))
        .route("/api/v2/news/{slug}", get(public))
        .route("/api/v2/wiki/{locale}/{*path}", get(public))
        .route("/api/v2/changelog", get(public))
        .route("/api/v2/changelog/{stream}", get(public))
        .route("/api/v2/changelog/{stream}/{build}", get(public))
        .route("/api/v2/comments", get(comments::list).post(comments::post))
        .route("/api/v2/comments/{id}", axum::routing::delete(comments::delete))
        .route("/api/v2/comments/{id}/vote", post(comments::vote).delete(comments::unvote))
        .route("/api/v2/seasonal-backgrounds", get(public))
        .route("/api/v2/spotlights", get(public))
        .route("/api/v2/tags", get(public))
        .route("/api/v2/screenshots", post(screenshot))
}

fn failure(e: impl std::fmt::Display) -> Response {
    tracing::error!("content API: {e}");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":"Content storage unavailable."}))).into_response()
}
async fn empty(_user: BearerUser) -> Json<Value> {
    Json(json!([]))
}
async fn kudosu_rankings(_user: BearerUser) -> Json<Value> {
    Json(json!({"ranking":[]}))
}

async fn favourites(State(app): State<AppState>, user: BearerUser) -> Response {
    match sqlx::query_scalar::<_, i64>("SELECT set_id FROM lazer_favourites WHERE user_id=? ORDER BY set_id")
        .bind(user.id)
        .fetch_all(&app.db)
        .await
    {
        Ok(ids) => Json(json!({"beatmapset_ids":ids})).into_response(),
        Err(e) => failure(e),
    }
}
async fn favourite(State(app): State<AppState>, user: BearerUser, Path(id): Path<i64>, form: FormFields) -> Response {
    let sql = match form.text("action") {
        Some("favourite") => "INSERT OR IGNORE INTO lazer_favourites(user_id,set_id) VALUES(?,?)",
        Some("unfavourite") => "DELETE FROM lazer_favourites WHERE user_id=? AND set_id=?",
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    match sqlx::query(sqlx::AssertSqlSafe(sql)).bind(user.id).bind(id).execute(&app.db).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => failure(e),
    }
}
#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    offset: i64,
    #[serde(default = "page_size")]
    limit: i64,
}
fn page_size() -> i64 {
    20
}
async fn user_sets(
    State(app): State<AppState>,
    _user: BearerUser,
    Path((id, kind)): Path<(i64, String)>,
    Query(page): Query<Page>,
) -> Response {
    let rows = if kind == "favourite" {
        sqlx::query_as::<_, (i64, i64)>("SELECT set_id, 0 FROM lazer_favourites WHERE user_id=? ORDER BY set_id LIMIT ? OFFSET ?")
            .bind(id)
            .bind(page.limit.clamp(1, 100))
            .bind(page.offset.max(0))
            .fetch_all(&app.db)
            .await
    } else if kind == "most_played" {
        sqlx::query_as::<_,(i64,i64)>("SELECT beatmap_id, COUNT(*) AS count FROM scores WHERE user_id=? GROUP BY beatmap_id ORDER BY count DESC, beatmap_id LIMIT ? OFFSET ?")
            .bind(id).bind(page.limit.clamp(1,100)).bind(page.offset.max(0)).fetch_all(&app.db).await
    } else {
        // Shrine does not host beatmap submission or nomination workflows.
        return Json(json!([])).into_response();
    };
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return failure(e),
    };
    let mut out = Vec::with_capacity(rows.len());
    for (id, count) in rows {
        if kind == "most_played" {
            if let Ok(Some(map)) = app.beatmaps.by_id(id).await
                && let Ok(Some(mut set)) = app.beatmaps.set_json(map.set_id).await
            {
                j::normalise_set(&mut set);
                if let Some(mut beatmap) = j::beatmap_with_set(&set, id) {
                    if let Some(object) = beatmap.as_object_mut() {
                        object.remove("beatmapset");
                    }
                    out.push(json!({"beatmap_id":id,"count":count,"beatmap":beatmap,"beatmapset":set}));
                }
            }
        } else if let Ok(Some(mut set)) = app.beatmaps.set_json(id).await {
            j::normalise_set(&mut set);
            out.push(set);
        }
    }
    Json(out).into_response()
}
async fn blocks(State(app): State<AppState>, user: BearerUser) -> Response {
    let ids =
        match sqlx::query_scalar::<_, i32>("SELECT target_id FROM lazer_blocks WHERE user_id=?").bind(user.id).fetch_all(&app.db).await {
            Ok(v) => v,
            Err(e) => return failure(e),
        };
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Ok(Some(u)) = users::by_id(&app.db, i64::from(id)).await {
            out.push(json!({"target_id":id,"relation_type":"block","target":j::compact_user(&app,u.id,&u.username,&u.country)}));
        }
    }
    Json(out).into_response()
}
#[derive(Deserialize)]
struct Target {
    target: i32,
}
async fn block(State(app): State<AppState>, user: BearerUser, Query(q): Query<Target>) -> Response {
    if q.target == user.id {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match sqlx::query("INSERT OR IGNORE INTO lazer_blocks(user_id,target_id) VALUES(?,?)")
        .bind(user.id)
        .bind(q.target)
        .execute(&app.db)
        .await
    {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => failure(e),
    }
}
async fn unblock(State(app): State<AppState>, user: BearerUser, Path(id): Path<i32>) -> Response {
    match sqlx::query("DELETE FROM lazer_blocks WHERE user_id=? AND target_id=?").bind(user.id).bind(id).execute(&app.db).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => failure(e),
    }
}
async fn options(State(app): State<AppState>, user: BearerUser, Json(body): Json<Value>) -> Response {
    if let Some(value) = body.pointer("/user/pm_friends_only").and_then(Value::as_bool) {
        if let Err(e)=sqlx::query("INSERT INTO lazer_options(user_id,pm_friends_only) VALUES(?,?) ON CONFLICT(user_id) DO UPDATE SET pm_friends_only=excluded.pm_friends_only").bind(user.id).bind(value).execute(&app.db).await { return failure(e); }
        for session in [app.online.stable(user.id), app.online.lazer(user.id)].into_iter().flatten() {
            session.state.lock().block_non_friend_pms = value;
        }
    }
    super::api::me(State(app), user).await
}
async fn report(State(app): State<AppState>, user: BearerUser, form: FormFields) -> Response {
    let fields: HashMap<_, _> =
        form.fields.iter().filter_map(|f| std::str::from_utf8(&f.data).ok().map(|v| (f.name.as_str(), v))).collect();
    match sqlx::query("INSERT INTO lazer_reports(user_id,body) VALUES(?,?)")
        .bind(user.id)
        .bind(json!(fields).to_string())
        .execute(&app.db)
        .await
    {
        Ok(row) => {
            tracing::info!(report_id = row.last_insert_rowid(), user_id = user.id, "User report received");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => failure(e),
    }
}
async fn tag_add(State(app): State<AppState>, user: BearerUser, Path((map, tag)): Path<(i64, i64)>) -> Response {
    tag_vote(&app, user.id, map, tag, true).await
}
async fn tag_remove(State(app): State<AppState>, user: BearerUser, Path((map, tag)): Path<(i64, i64)>) -> Response {
    tag_vote(&app, user.id, map, tag, false).await
}
async fn tag_vote(app: &AppState, user: i32, map: i64, tag: i64, add: bool) -> Response {
    let sql = if add {
        "INSERT OR IGNORE INTO lazer_tag_votes(user_id,beatmap_id,tag_id) VALUES(?,?,?)"
    } else {
        "DELETE FROM lazer_tag_votes WHERE user_id=? AND beatmap_id=? AND tag_id=?"
    };
    match sqlx::query(sqlx::AssertSqlSafe(sql)).bind(user).bind(map).bind(tag).execute(&app.db).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => failure(e),
    }
}
async fn beatmaps(State(app): State<AppState>, _user: BearerUser, Query(q): Query<Vec<(String, String)>>) -> Json<Value> {
    let mut maps = Vec::new();
    for (_, id) in q.iter().filter(|(k, _)| k == "ids[]").take(50) {
        if let Ok(id) = id.parse::<i64>()
            && let Ok(Some(map)) = app.beatmaps.by_id(id).await
            && let Ok(Some(set)) = app.beatmaps.set_json(map.set_id).await
            && let Some(b) = j::beatmap_with_set(&set, id)
        {
            maps.push(b);
        }
    }
    Json(json!({"beatmaps":maps}))
}
async fn search_users(State(app): State<AppState>, _user: BearerUser, Query(q): Query<HashMap<String, String>>) -> Response {
    let needle = format!("%{}%", q.get("query").map(String::as_str).unwrap_or_default());
    let ids = match sqlx::query_scalar::<_, i32>("SELECT id FROM users WHERE username LIKE ? ORDER BY username LIMIT 50")
        .bind(needle)
        .fetch_all(&app.db)
        .await
    {
        Ok(v) => v,
        Err(e) => return failure(e),
    };
    let mut out = Vec::new();
    for id in ids {
        if let Ok(Some(u)) = users::by_id(&app.db, i64::from(id)).await {
            out.push(j::compact_user(&app, u.id, &u.username, &u.country));
        }
    }
    Json(json!({"user":{"total":out.len(),"data":out}})).into_response()
}

type Cache = Mutex<HashMap<String, (Instant, Value)>>;
static PUBLIC_CACHE: LazyLock<Cache> = LazyLock::new(|| Mutex::new(HashMap::new()));
async fn public(State(app): State<AppState>, OriginalUri(uri): OriginalUri) -> Response {
    let key = uri.path_and_query().map(|p| p.as_str()).unwrap_or(uri.path()).to_owned();
    let cache = &PUBLIC_CACHE;
    if let Some((at, value)) = cache.lock().unwrap().get(&key)
        && at.elapsed() < Duration::from_secs(300)
    {
        return Json(value.clone()).into_response();
    }
    let path = uri.path().trim_start_matches("/api/v2/");
    let result = public_content(&app, path, uri.query()).await;
    match result {
        Ok(value) => {
            let mut c = cache.lock().unwrap();
            if c.len() >= 256 {
                c.clear();
            }
            c.insert(key, (Instant::now(), value.clone()));
            Json(value).into_response()
        }
        Err(e) => {
            tracing::warn!(path, "Public content unavailable: {e:#}");
            let value = cache.lock().unwrap().get(&key).map(|(_, v)| v.clone()).unwrap_or_else(|| unavailable_content(path));
            cache.lock().unwrap().insert(key, (Instant::now(), value.clone()));
            Json(value).into_response()
        }
    }
}
fn unavailable_content(path: &str) -> Value {
    if path == "news" {
        return json!({"news_posts":[],"news_sidebar":{"current_year":chrono::Datelike::year(&chrono::Utc::now()),"news_posts":[],"years":[]},"cursor":null});
    }
    if path == "changelog" {
        return json!({"builds":[],"streams":[]});
    }
    if path.starts_with("changelog/") {
        return json!({"id":0,"version":path.rsplit('/').next(),"display_version":"Temporarily unavailable","created_at":"1970-01-01T00:00:00Z","update_stream":{"id":0,"name":"lazer","display_name":"lazer"},"changelog_entries":[],"versions":{"next":null,"previous":null}});
    }
    json!({"layout":"page","locale":"en","markdown":"This public content is temporarily unavailable. Please try again later.","path":path.trim_start_matches("wiki/"),"title":"Temporarily unavailable","subtitle":null,"tags":[]})
}
async fn public_content(app: &AppState, path: &str, query: Option<&str>) -> anyhow::Result<Value> {
    // API v2 rejects anonymous requests; public pages expose the same data without OAuth.
    if path.starts_with("wiki/") {
        let mut parts = path.splitn(3, '/');
        parts.next();
        let locale = parts.next().unwrap_or("en");
        let article = parts.next().unwrap_or("Main_page");
        anyhow::ensure!(!article.split('/').any(|p| p == "..") && !locale.contains('.'), "Invalid wiki path");
        let url = format!("https://raw.githubusercontent.com/ppy/osu-wiki/master/wiki/{article}/{locale}.md");
        let mut response = app.beatmaps.http.get(url).send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND && locale != "en" {
            response =
                app.beatmaps.http.get(format!("https://raw.githubusercontent.com/ppy/osu-wiki/master/wiki/{article}/en.md")).send().await?;
        }
        let markdown = response.error_for_status()?.text().await?;
        let markdown = wiki_markdown(&markdown, article);
        return Ok(
            json!({"layout":"page","locale":locale,"markdown":markdown,"path":article,"title":article.rsplit('/').next().unwrap_or(article).replace('_'," "),"subtitle":null,"tags":[]}),
        );
    }
    let (page, script) = if path == "news" || path.starts_with("news/") {
        (format!("home/{path}"), None)
    } else if path == "changelog" || path.starts_with("changelog/") {
        (format!("home/{path}"), Some(if path == "changelog" { "json-index" } else { "json-build" }))
    } else {
        return Ok(match path {
            "comments" => {
                json!({"commentable_meta":[],"comments":[],"included_comments":[],"pinned_comments":[],"user_votes":[],"users":[],"has_more":false,"has_more_id":null,"total":0,"top_level_count":0,"user_follow":false})
            }
            "seasonal-backgrounds" => json!({"ends_at":"2099-01-01T00:00:00Z","backgrounds":[]}),
            "spotlights" => json!({"spotlights":[]}),
            "tags" => json!({"tags":[]}),
            _ => anyhow::bail!("Unsupported public content"),
        });
    };
    let mut url = reqwest::Url::parse(&format!("https://osu.ppy.sh/{page}"))?;
    url.set_query(query);
    let html = app.beatmaps.http.get(url).send().await?.error_for_status()?.text().await?;
    if let Some(script) = script {
        return script_json(&html, script);
    }
    let marker = "data-props=\"";
    for segment in html.split(marker).skip(1) {
        if let Some(raw) = segment.split('"').next() {
            let decoded =
                raw.replace("&quot;", "\"").replace("&#039;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
            if let Ok(v) = serde_json::from_str::<Value>(&decoded)
                && let Some(data) = v.get("data")
            {
                return Ok(data.clone());
            }
        }
    }
    anyhow::bail!("Public page data not found")
}
fn script_json(html: &str, id: &str) -> anyhow::Result<Value> {
    let marker = format!("id=\"{id}\"");
    let after = html.split_once(&marker).ok_or_else(|| anyhow::anyhow!("Missing {id}"))?.1;
    let raw = after.split_once('>').and_then(|(_, s)| s.split_once("</script>")).ok_or_else(|| anyhow::anyhow!("Malformed script"))?.0;
    Ok(serde_json::from_str(raw.trim())?)
}

async fn pin(State(app): State<AppState>, user: BearerUser, Path(id): Path<i64>) -> Response {
    set_pin(&app, user.id, id, true).await
}
async fn unpin(State(app): State<AppState>, user: BearerUser, Path(id): Path<i64>) -> Response {
    set_pin(&app, user.id, id, false).await
}
async fn set_pin(app: &AppState, user: i32, id: i64, add: bool) -> Response {
    let sql = if add {
        "INSERT OR IGNORE INTO lazer_pins(user_id,score_id) SELECT user_id,id FROM scores WHERE user_id=? AND id=?"
    } else {
        "DELETE FROM lazer_pins WHERE user_id=? AND score_id=?"
    };
    match sqlx::query(sqlx::AssertSqlSafe(sql)).bind(user).bind(id).execute(&app.db).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => failure(e),
    }
}
async fn map_scores(app: &AppState, map: i64, user: i64, q: &HashMap<String, String>) -> anyhow::Result<Vec<crate::scores::ScoreRow>> {
    let mode = q.get("mode").and_then(|m| j::mode_from_name(m)).unwrap_or(0);
    Ok(sqlx::query_as("SELECT s.*,u.username,u.country FROM scores s JOIN users u ON u.id=s.user_id WHERE s.beatmap_id=? AND s.user_id=? AND s.mode=? AND s.client='lazer' AND s.passed=1 AND s.unranked=0 ORDER BY s.score DESC,s.id ASC LIMIT 100")
        .bind(map).bind(user).bind(mode).fetch_all(&app.db).await?)
}
async fn user_map_scores(
    State(app): State<AppState>,
    _user: BearerUser,
    Path((map, user)): Path<(i64, i64)>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    match map_scores(&app, map, user, &q).await {
        Ok(rows) => Json(json!({"scores":rows.iter().map(|s|j::score(&app,s)).collect::<Vec<_>>()})).into_response(),
        Err(e) => failure(e),
    }
}
async fn user_map_score(
    State(app): State<AppState>,
    _user: BearerUser,
    Path((map, user)): Path<(i64, i64)>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let rows = match map_scores(&app, map, user, &q).await {
        Ok(v) => v,
        Err(e) => return failure(e),
    };
    let Some(score) = rows.first() else { return Json(json!({"position":0,"score":null})).into_response() };
    let position: i64=match sqlx::query_scalar("SELECT COUNT(DISTINCT user_id)+1 FROM scores WHERE beatmap_id=? AND mode=? AND client='lazer' AND passed=1 AND unranked=0 AND score>?").bind(map).bind(score.mode).bind(score.score).fetch_one(&app.db).await {Ok(v)=>v,Err(e)=>return failure(e)};
    Json(json!({"position":position,"score":j::score(&app,score)})).into_response()
}

async fn screenshot(State(app): State<AppState>, user: BearerUser, form: FormFields) -> Response {
    let Some(bytes) = form.file("screenshot") else { return StatusCode::BAD_REQUEST.into_response() };
    if bytes.len() > 10 * 1024 * 1024 {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let extension = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "jpg"
    } else {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    };
    let name = format!("{}.{extension}", uuid::Uuid::new_v4().simple());
    match tokio::fs::write(app.config.data_path(format!("screenshots/{name}")), bytes).await {
        Ok(()) => {
            tracing::info!(user_id = user.id, "Screenshot uploaded");
            Json(json!({"url":format!("{}/ss/{name}",app.config.web_base())})).into_response()
        }
        Err(e) => failure(e),
    }
}

pub(super) async fn profile_counts(app: &AppState, user: i64, mode: u8, value: &mut Value) -> anyhow::Result<()> {
    for (field, sql) in [
        ("favourite_beatmapset_count", "SELECT COUNT(*) FROM lazer_favourites WHERE user_id=?"),
        ("comments_count", "SELECT COUNT(*) FROM lazer_comments WHERE user_id=? AND deleted_at IS NULL"),
        ("beatmap_playcounts_count", "SELECT COUNT(DISTINCT beatmap_id) FROM scores WHERE user_id=?"),
    ] {
        value[field] = json!(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql)).bind(user).fetch_one(&app.db).await?);
    }
    let recent = format!("1=1 {}", super::scores::recent_condition(true));
    for (field, condition) in [
        ("scores_best_count", "s.passed=1 AND s.pp>0 AND s.unranked=0"),
        ("scores_recent_count", recent.as_str()),
        ("scores_pinned_count", "EXISTS(SELECT 1 FROM lazer_pins p WHERE p.user_id=s.user_id AND p.score_id=s.id)"),
        (
            "scores_first_count",
            "s.passed=1 AND s.unranked=0 AND s.client='lazer' AND NOT EXISTS(SELECT 1 FROM scores x WHERE x.beatmap_id=s.beatmap_id AND x.mode=s.mode AND x.client=s.client AND x.passed=1 AND x.unranked=0 AND (x.score>s.score OR (x.score=s.score AND x.id<s.id)))",
        ),
    ] {
        let count = if field == "scores_best_count" { "COUNT(DISTINCT s.beatmap_id)" } else { "COUNT(*)" };
        let sql = format!("SELECT {count} FROM scores s WHERE s.user_id=? AND s.mode=? AND {condition}");
        value[field] =
            json!(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.as_str())).bind(user).bind(mode).fetch_one(&app.db).await?);
    }
    Ok(())
}

pub(super) async fn favourite_search(app: &AppState, user: i32, query: &str, offset: i64, limit: usize) -> Response {
    let ids = match sqlx::query_scalar::<_, i64>("SELECT set_id FROM lazer_favourites WHERE user_id=? ORDER BY set_id DESC")
        .bind(user)
        .fetch_all(&app.db)
        .await
    {
        Ok(ids) => ids,
        Err(e) => return failure(e),
    };
    let needle = query.to_lowercase();
    let mut sets = Vec::new();
    for id in ids {
        if let Ok(Some(mut set)) = app.beatmaps.set_json(id).await {
            let haystack = format!(
                "{} {} {} {}",
                set["artist"].as_str().unwrap_or_default(),
                set["title"].as_str().unwrap_or_default(),
                set["creator"].as_str().unwrap_or_default(),
                set["tags"].as_str().unwrap_or_default()
            )
            .to_lowercase();
            if !needle.is_empty() && !haystack.contains(&needle) {
                continue;
            }
            j::normalise_set(&mut set);
            sets.push(set);
        }
    }
    let total = sets.len();
    let cursor = if offset as usize + limit < total { json!({"offset":offset+limit as i64}) } else { Value::Null };
    Json(json!({"beatmapsets":sets.into_iter().skip(offset as usize).take(limit).collect::<Vec<_>>(),"total":total,"cursor":cursor}))
        .into_response()
}

fn wiki_markdown(source: &str, article: &str) -> String {
    let source = source.strip_prefix("---\n").and_then(|s| s.split_once("\n---").map(|(_, body)| body.trim_start())).unwrap_or(source);
    let mut out = String::with_capacity(source.len());
    let mut remaining = source;
    while let Some(start) = remaining.find("![") {
        let Some(open) = remaining[start..].find("](").map(|n| start + n + 2) else { break };
        let tail = &remaining[open..];
        let end = tail.find(|c: char| c == ')' || c.is_whitespace()).unwrap_or(tail.len());
        let url = &tail[..end];
        out.push_str(&remaining[..open]);
        if url.starts_with('/') && !url.starts_with("//") {
            out.push_str("https://osu.ppy.sh");
        } else if !url.contains(':') && !url.starts_with("//") {
            out.push_str("https://osu.ppy.sh/wiki/");
            out.push_str(article);
            out.push('/');
        }
        out.push_str(url);
        remaining = &tail[end..];
    }
    out.push_str(remaining);
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracts_script_payload_without_executing_html() {
        assert_eq!(
            script_json("<script id=\"json-build\" type=\"application/json\">{\"id\":42}</script>", "json-build").unwrap(),
            json!({"id":42})
        );
        assert!(script_json("<script id=\"other\">{}</script>", "json-build").is_err());
    }
    #[test]
    fn resolves_relative_wiki_images_and_strips_front_matter() {
        assert_eq!(
            wiki_markdown("---\nlayout: page\n---\n![x](img/a.png) ![y](/wiki/shared.png) ![z](https://i.ppy.sh/a.png)", "Gameplay"),
            "![x](https://osu.ppy.sh/wiki/Gameplay/img/a.png) ![y](https://osu.ppy.sh/wiki/shared.png) ![z](https://i.ppy.sh/a.png)"
        );
    }
}
