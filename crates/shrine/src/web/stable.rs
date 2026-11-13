//! `osu.<domain>/web/*` endpoints used by stable.

use std::collections::HashMap;
use std::fmt::Write as _;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;

use super::form::FormFields;
use crate::beatmaps::Beatmap;
use crate::crypto::{Rijndael256, score_key};
use crate::scores::{self, NewScore, STABLE, Scope};
use crate::scoring::{Hits, mods};
use crate::state::AppState;
use crate::users::User;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/web/osu-osz2-getscores.php", get(getscores))
        .route("/web/osu-submit-modular-selector.php", post(submit_score))
        .route("/web/osu-submit-modular.php", post(submit_score))
        .route("/web/osu-getreplay.php", get(get_replay))
        .route("/web/osu-search.php", get(direct_search))
        .route("/web/osu-search-set.php", get(direct_search_set))
        .route("/web/osu-getbeatmapinfo.php", post(get_beatmap_info))
        .route("/web/osu-getfriends.php", get(get_friends))
        .route("/web/maps/{filename}", get(get_osu_file))
        .route("/web/bancho_connect.php", get(|| async { "" }))
        .route("/web/lastfm.php", get(|| async { "-3" }))
        .route("/web/osu-getseasonal.php", get(|| async { "[]" }))
        .route("/web/osu-error.php", post(|| async { "" }))
        .route("/web/check-updates.php", get(|| async { "[]" }))
        .route("/web/osu-markasread.php", get(|| async { "" }))
        .route("/web/osu-checktweets.php", get(|| async { "" }))
        .route("/web/osu-rate.php", get(|| async { "alreadyvoted\n10.0" }))
        .route("/web/osu-comment.php", post(|| async { "" }))
        .route("/web/osu-getfavourites.php", get(|| async { "" }))
        .route("/web/osu-addfavourite.php", get(|| async { "You can't favourite maps on this server yet." }))
        .route("/web/osu-screenshot.php", post(upload_screenshot))
        .route("/ss/{name}", get(get_screenshot))
        .route("/d/{id}", get(download_set))
}

type Params = Query<HashMap<String, String>>;

fn param<'a>(q: &'a HashMap<String, String>, key: &str) -> &'a str {
    q.get(key).map(String::as_str).unwrap_or_default()
}

/// Authenticates the `u`/`h`-style credentials stable sends with web requests.
async fn auth(app: &AppState, name: &str, password_md5: &str) -> Option<User> {
    match app.auth.login(&app.db, name, password_md5).await {
        Ok(Some(user)) if user.can_login() => Some(user),
        Ok(_) => None,
        Err(e) => {
            tracing::error!("web auth failed: {e:#}");
            None
        }
    }
}

fn text(s: String) -> Response {
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], s).into_response()
}

fn score_line(s: &scores::ScoreRow, rank: i64) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        s.id,
        s.username,
        s.score,
        s.max_combo,
        s.n50,
        s.n100,
        s.n300,
        s.nmiss,
        s.nkatu,
        s.ngeki,
        u8::from(s.perfect),
        s.mods,
        s.user_id,
        rank,
        s.created_at,
        u8::from(s.has_replay)
    )
}

async fn getscores(State(app): State<AppState>, Query(q): Params) -> Response {
    let Some(user) = auth(&app, param(&q, "us"), param(&q, "ha")).await else {
        return (StatusCode::UNAUTHORIZED, "error: pass").into_response();
    };
    let md5 = param(&q, "c");
    let mode: u8 = param(&q, "m").parse().unwrap_or(0).min(3);
    let lb_type: u8 = param(&q, "v").parse().unwrap_or(1);
    let selected_mods: u32 = param(&q, "mods").parse().unwrap_or(0);

    let map = match app.beatmaps.by_md5(md5).await {
        Ok(Some(map)) => map,
        Ok(None) => {
            // Known filename with a different md5 means the local copy is outdated.
            let filename = param(&q, "f");
            return match app.beatmaps.by_filename(filename).await {
                Ok(Some(_)) => text("1|false".into()),
                _ => text("-1|false".into()),
            };
        }
        Err(e) => {
            tracing::warn!("getscores lookup failed: {e:#}");
            return text("-1|false".into());
        }
    };
    if !map.has_leaderboard() {
        return text(format!("{}|false", map.stable_status()));
    }

    let scope = match lb_type {
        2 => Scope::Mods(selected_mods),
        3 => Scope::Friends(user.id),
        4 => Scope::Country(user.country.clone()),
        _ => Scope::Global,
    };
    let rows = match scores::leaderboard(&app.db, &map.md5, mode, STABLE, &scope, 50).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::error!("leaderboard query failed: {e:#}");
            return text(format!("{}|false", map.stable_status()));
        }
    };
    let pb_mods = matches!(scope, Scope::Mods(_)).then_some(selected_mods);
    let pb = scores::personal_best(&app.db, &map.md5, mode, STABLE, user.id, pb_mods).await.ok().flatten();

    let mut out = format!("{}|false|{}|{}|{}|0|\n0\n{}\n10.0\n", map.stable_status(), map.id, map.set_id, rows.len(), map.full_name());
    if let Some((score, rank)) = &pb {
        out.push_str(&score_line(score, *rank));
    }
    out.push('\n');
    for (i, row) in rows.iter().enumerate() {
        let _ = writeln!(out, "{}", score_line(row, i as i64 + 1));
    }
    text(out)
}

/// Decrypted, colon separated score data from `osu-submit-modular-selector`.
struct StableScore {
    map_md5: String,
    username: String,
    checksum: String,
    hits: Hits,
    score: i64,
    max_combo: i64,
    perfect: bool,
    grade: String,
    mods: u32,
    passed: bool,
    mode: u8,
}

fn parse_score_data(data: &str) -> Option<StableScore> {
    let f: Vec<&str> = data.split(':').collect();
    if f.len() < 17 {
        return None;
    }
    let n = |i: usize| f[i].trim().parse::<u32>().ok();
    Some(StableScore {
        map_md5: f[0].to_owned(),
        username: f[1].trim_end().to_owned(),
        checksum: f[2].to_owned(),
        hits: Hits { n300: n(3)?, n100: n(4)?, n50: n(5)?, ngeki: n(6)?, nkatu: n(7)?, nmiss: n(8)? },
        score: f[9].parse().ok()?,
        max_combo: f[10].parse().ok()?,
        perfect: f[11] == "True",
        grade: f[12].to_owned(),
        mods: f[13].parse().ok()?,
        passed: f[14] == "True",
        mode: f[15].parse::<u8>().ok()?.min(3),
    })
}

fn decrypt_score(form: &FormFields) -> Option<String> {
    let iv: [u8; 32] = B64.decode(form.text("iv")?).ok()?.try_into().ok()?;
    let key = score_key(form.text("osuver")?)?;
    let data = B64.decode(form.text("score")?).ok()?;
    String::from_utf8(Rijndael256::new(&key).decrypt_cbc(&iv, &data)?).ok()
}

async fn submit_score(State(app): State<AppState>, form: FormFields) -> Response {
    match submit_score_inner(&app, &form).await {
        Ok(body) => text(body),
        Err(e) => {
            tracing::error!("score submission failed: {e:#}");
            text("error: no".into())
        }
    }
}

async fn submit_score_inner(app: &AppState, form: &FormFields) -> anyhow::Result<String> {
    let Some(data) = decrypt_score(form) else {
        tracing::warn!("undecryptable score submission");
        return Ok("error: no".into());
    };
    let Some(s) = parse_score_data(&data) else {
        tracing::warn!("malformed score data");
        return Ok("error: no".into());
    };
    let Some(user) = auth(app, &s.username, form.text("pass").unwrap_or_default()).await else {
        return Ok("error: pass".into());
    };
    let Some(map) = app.beatmaps.by_md5(&s.map_md5).await? else {
        return Ok("error: beatmap".into());
    };
    if scores::by_checksum(&app.db, &s.checksum).await?.is_some() {
        tracing::info!(user = %user.username, "duplicate score submission ignored");
        return Ok("error: no".into());
    }
    let unranked = s.mods & mods::UNRANKED != 0;
    let playtime = if s.passed { map.total_length } else { form.text("ft").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0) / 1000 };
    let replay = form.file("score").filter(|r| s.passed && !r.is_empty());
    let new = NewScore {
        user_id: user.id,
        mode: s.mode,
        client: STABLE,
        score: s.score,
        max_combo: s.max_combo,
        hits: s.hits,
        mods: s.mods,
        mods_json: None,
        statistics: None,
        max_statistics: None,
        accuracy: s.hits.accuracy(s.mode),
        grade: s.grade.clone(),
        perfect: s.perfect,
        passed: s.passed,
        unranked,
        client_version: form.text("osuver").unwrap_or_default().to_owned(),
        checksum: Some(s.checksum.clone()),
        started_at: None,
        playtime,
    };
    let result = scores::submit(app, &map, new, replay.map(|b| b.as_ref())).await?;
    tracing::info!(user = %user.username, map = map.id, score = s.score, pp = result.pp, passed = s.passed, "stable score submitted");
    if !s.passed {
        return Ok("error: no".into());
    }
    Ok(submission_charts(app, &map, &user, &result))
}

fn submission_charts(app: &AppState, map: &Beatmap, user: &User, r: &scores::Submitted) -> String {
    let web = app.config.web_base();
    let before = r.previous_best.as_ref();
    let after = r.new_best.as_ref();
    let opt = |v: Option<String>| v.unwrap_or_default();
    let map_chart = [
        ("chartId", "beatmap".to_owned()),
        ("chartUrl", format!("{web}/b/{}", map.id)),
        ("chartName", "Beatmap Ranking".to_owned()),
        ("rankBefore", opt(before.map(|b| b.1.to_string()))),
        ("rankAfter", opt(after.map(|a| a.1.to_string()))),
        ("rankedScoreBefore", opt(before.map(|b| b.0.score.to_string()))),
        ("rankedScoreAfter", opt(after.map(|a| a.0.score.to_string()))),
        ("totalScoreBefore", opt(before.map(|b| b.0.score.to_string()))),
        ("totalScoreAfter", opt(after.map(|a| a.0.score.to_string()))),
        ("maxComboBefore", opt(before.map(|b| b.0.max_combo.to_string()))),
        ("maxComboAfter", opt(after.map(|a| a.0.max_combo.to_string()))),
        ("accuracyBefore", opt(before.map(|b| format!("{:.2}", b.0.accuracy * 100.0)))),
        ("accuracyAfter", opt(after.map(|a| format!("{:.2}", a.0.accuracy * 100.0)))),
        ("ppBefore", opt(before.map(|b| format!("{:.0}", b.0.pp)))),
        ("ppAfter", opt(after.map(|a| format!("{:.0}", a.0.pp)))),
        ("onlineScoreId", r.id.to_string()),
    ];
    let (sb, sa) = (&r.stats_before, &r.stats_after);
    let overall_chart = [
        ("chartId", "overall".to_owned()),
        ("chartUrl", format!("{web}/u/{}", user.id)),
        ("chartName", "Overall Ranking".to_owned()),
        ("rankBefore", sb.rank.to_string()),
        ("rankAfter", sa.rank.to_string()),
        ("rankedScoreBefore", sb.ranked_score.to_string()),
        ("rankedScoreAfter", sa.ranked_score.to_string()),
        ("totalScoreBefore", sb.total_score.to_string()),
        ("totalScoreAfter", sa.total_score.to_string()),
        ("maxComboBefore", sb.max_combo.to_string()),
        ("maxComboAfter", sa.max_combo.to_string()),
        ("accuracyBefore", format!("{:.2}", sb.accuracy)),
        ("accuracyAfter", format!("{:.2}", sa.accuracy)),
        ("ppBefore", format!("{:.0}", sb.pp)),
        ("ppAfter", format!("{:.0}", sa.pp)),
        ("achievements-new", String::new()),
    ];
    let join = |entries: &[(&str, String)]| entries.iter().map(|(k, v)| format!("{k}:{v}")).collect::<Vec<_>>().join("|");
    format!(
        "beatmapId:{}|beatmapSetId:{}|beatmapPlaycount:{}|beatmapPasscount:{}|approvedDate:{}\n{}\n{}",
        map.id,
        map.set_id,
        map.plays + 1,
        map.passes + 1,
        map.last_update,
        join(&map_chart),
        join(&overall_chart)
    )
}

async fn get_replay(State(app): State<AppState>, Query(q): Params) -> Response {
    if auth(&app, param(&q, "u"), param(&q, "h")).await.is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(id) = param(&q, "c").parse::<i64>() else { return StatusCode::BAD_REQUEST.into_response() };
    let Ok(Some(score)) = scores::by_id(&app.db, id).await else { return StatusCode::NOT_FOUND.into_response() };
    if score.client != STABLE {
        // lazer replays are full .osr files; stable only wants the frame data.
        return match crate::replay::frames_from_osr(&scores::replay_path(&app, id)).await {
            Ok(frames) => frames.into_response(),
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        };
    }
    match tokio::fs::read(scores::replay_path(&app, id)).await {
        Ok(data) => data.into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn get_friends(State(app): State<AppState>, Query(q): Params) -> Response {
    let Some(user) = auth(&app, param(&q, "u"), param(&q, "h")).await else { return StatusCode::UNAUTHORIZED.into_response() };
    let ids: Vec<(i64,)> =
        sqlx::query_as("SELECT friend_id FROM friends WHERE user_id = ?").bind(user.id).fetch_all(&app.db).await.unwrap_or_default();
    text(ids.iter().map(|(id,)| id.to_string()).collect::<Vec<_>>().join("\n"))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct BeatmapInfoRequest {
    #[serde(default)]
    filenames: Vec<String>,
    #[serde(default)]
    ids: Vec<i64>,
}

async fn get_beatmap_info(State(app): State<AppState>, Query(q): Params, body: Bytes) -> Response {
    let Some(user) = auth(&app, param(&q, "u"), param(&q, "h")).await else { return StatusCode::UNAUTHORIZED.into_response() };
    let Ok(req) = serde_json::from_slice::<BeatmapInfoRequest>(&body) else { return StatusCode::BAD_REQUEST.into_response() };
    let mut out = String::new();
    let mut maps: Vec<(usize, Beatmap)> = Vec::new();
    for (i, filename) in req.filenames.iter().enumerate() {
        if let Ok(Some(map)) = app.beatmaps.by_filename(filename).await {
            maps.push((i, map));
        }
    }
    for id in &req.ids {
        if let Ok(Some(map)) = app.beatmaps.by_id(*id).await {
            maps.push((usize::MAX, map));
        }
    }
    for (i, map) in maps {
        let mut grades = Vec::with_capacity(4);
        for mode in 0..4u8 {
            let best = scores::personal_best(&app.db, &map.md5, mode, STABLE, user.id, None).await.ok().flatten();
            grades.push(best.map(|(s, _)| s.grade).unwrap_or_else(|| "N".into()));
        }
        let index = if i == usize::MAX { -1 } else { i as i64 };
        let _ = writeln!(out, "{index}|{}|{}|{}|{}|{}", map.id, map.set_id, map.md5, map.stable_status(), grades.join("|"));
    }
    text(out)
}

/// stable's osu!direct `r` filter to an osu!api ranked status.
fn direct_status(r: &str) -> Option<i64> {
    match r {
        "0" | "7" => Some(1),
        "2" => Some(0),
        "3" => Some(3),
        "5" => Some(-2),
        "8" => Some(4),
        _ => None,
    }
}

fn direct_set_line(set: &serde_json::Value, with_diffs: bool) -> Option<String> {
    let id = set["id"].as_i64()?;
    let s = |k: &str| set[k].as_str().unwrap_or_default().replace('|', "-");
    let mut line = format!(
        "{id}.osz|{}|{}|{}|{}|10.0|{}|{id}|0|{}|0|0|0",
        s("artist"),
        s("title"),
        s("creator"),
        set["ranked"].as_i64().unwrap_or(0),
        s("last_updated"),
        u8::from(set["video"].as_bool().unwrap_or(false)),
    );
    if with_diffs {
        let diffs: Vec<String> = set["beatmaps"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|b| {
                format!(
                    "[{:.2}⭐] {} {{cs: {} / od: {} / ar: {} / hp: {}}}@{}",
                    b["difficulty_rating"].as_f64().unwrap_or(0.0),
                    b["version"].as_str().unwrap_or_default().replace([',', '|'], " "),
                    b["cs"],
                    b["accuracy"],
                    b["ar"],
                    b["drain"],
                    b["mode_int"].as_i64().unwrap_or(0)
                )
            })
            .collect();
        let _ = write!(line, "|{}", diffs.join(","));
    }
    Some(line)
}

async fn direct_search(State(app): State<AppState>, Query(q): Params) -> Response {
    if auth(&app, param(&q, "u"), param(&q, "h")).await.is_none() {
        return text("-1\nAuthentication failed.".into());
    }
    let query = match param(&q, "q") {
        "Newest" | "Top Rated" | "Most Played" => "",
        other => other,
    };
    let mode = param(&q, "m").parse::<i64>().ok().filter(|m| (0..=3).contains(m));
    let page: i64 = param(&q, "p").parse().unwrap_or(0);
    match app.beatmaps.search(query, direct_status(param(&q, "r")), mode, page * 100, 100).await {
        Ok(sets) => {
            let lines: Vec<String> = sets.iter().filter_map(|s| direct_set_line(s, true)).collect();
            // "101" tells the client another page exists.
            let count = if lines.len() == 100 { 101 } else { lines.len() };
            text(format!("{count}\n{}", lines.join("\n")))
        }
        Err(e) => {
            tracing::warn!("osu!direct search failed: {e:#}");
            text("-1\nThe beatmap mirror is unavailable.".into())
        }
    }
}

async fn direct_search_set(State(app): State<AppState>, Query(q): Params) -> Response {
    if auth(&app, param(&q, "u"), param(&q, "h")).await.is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let set_id = if let Ok(s) = param(&q, "s").parse::<i64>() {
        Some(s)
    } else if let Ok(b) = param(&q, "b").parse::<i64>() {
        app.beatmaps.by_id(b).await.ok().flatten().map(|m| m.set_id)
    } else {
        app.beatmaps.by_md5(param(&q, "c")).await.ok().flatten().map(|m| m.set_id)
    };
    let Some(set_id) = set_id else { return text(String::new()) };
    match app.beatmaps.set_json(set_id).await {
        Ok(Some(set)) => text(direct_set_line(&set, false).unwrap_or_default()),
        _ => text(String::new()),
    }
}

async fn download_set(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    let no_video = id.ends_with('n');
    let Ok(set_id) = id.trim_end_matches('n').parse::<i64>() else { return StatusCode::BAD_REQUEST.into_response() };
    Redirect::to(&app.beatmaps.download_url(set_id, no_video)).into_response()
}

async fn get_osu_file(State(app): State<AppState>, Path(filename): Path<String>) -> Response {
    let Ok(Some(old)) = app.beatmaps.by_filename(&filename).await else { return StatusCode::NOT_FOUND.into_response() };
    // The client asks because its copy is outdated: refresh the set first.
    if let Err(e) = app.beatmaps.fetch_set(old.set_id).await {
        tracing::warn!("refreshing set {} failed: {e:#}", old.set_id);
    }
    let Ok(Some(map)) = app.beatmaps.by_id(old.id).await else { return StatusCode::NOT_FOUND.into_response() };
    match app.beatmaps.osu_file(&map).await {
        Ok(path) => match tokio::fs::read(path).await {
            Ok(data) => data.into_response(),
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        },
        Err(e) => {
            tracing::warn!("fetching .osu {} failed: {e:#}", map.id);
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

async fn upload_screenshot(State(app): State<AppState>, form: FormFields) -> Response {
    let (Some(user), Some(data)) =
        (auth(&app, form.text("u").unwrap_or_default(), form.text("p").unwrap_or_default()).await, form.file("ss"))
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let ext = if data.starts_with(b"\x89PNG") {
        "png"
    } else if data.starts_with(b"\xff\xd8") {
        "jpg"
    } else {
        return (StatusCode::BAD_REQUEST, "invalid image").into_response();
    };
    let name = format!("{}.{ext}", crate::crypto::random_token(8));
    if let Err(e) = tokio::fs::write(app.config.data_path(format!("screenshots/{name}")), data).await {
        tracing::error!("saving screenshot failed: {e}");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    tracing::info!(user = %user.username, "screenshot {name} uploaded");
    text(name)
}

async fn get_screenshot(State(app): State<AppState>, Path(name): Path<String>) -> Response {
    let valid = name.len() < 40 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') && !name.starts_with('.');
    if !valid {
        return StatusCode::NOT_FOUND.into_response();
    }
    let content_type = if name.ends_with(".png") { "image/png" } else { "image/jpeg" };
    match tokio::fs::read(app.config.data_path(format!("screenshots/{name}"))).await {
        Ok(data) => ([(header::CONTENT_TYPE, content_type)], data).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_decrypted_score_data() {
        let data =
            "a5b99395a42bd55bc5eb1d2411cbdf8b:Sylvia :checksum:100:2:0:30:1:0:123456:150:False:A:72:True:0:251113120000:20250107        ";
        let s = parse_score_data(data).unwrap();
        assert_eq!(s.username, "Sylvia");
        assert_eq!(s.hits, Hits { n300: 100, n100: 2, n50: 0, ngeki: 30, nkatu: 1, nmiss: 0 });
        assert_eq!(s.mods, 72);
        assert!(s.passed && !s.perfect);
    }
}
