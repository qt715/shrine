//! Public score details and replay downloads.

use axum::{
    Router,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
    routing::get,
};
use maud::{Markup, html};
use serde_json::Value;

use super::{PageMeta, PageResult, SiteError, fmt, layout_with_meta, session::Viewer};
use crate::{
    scores::{self, ScoreRow},
    state::AppState,
    users,
};

pub const CSS: &str = r#"
.score-map-cover { width:100%; height:180px; object-fit:cover; border-radius:var(--radius); margin-bottom:20px; }
.score-player { display:flex; align-items:center; gap:14px; margin-bottom:20px; }
.score-player .grade { margin-left:auto; font-size:3rem; }
.score-result { display:flex; flex-wrap:wrap; align-items:center; gap:12px; margin:16px 0; }
.score-hits { display:flex; flex-wrap:wrap; gap:10px; }
.score-hit { flex:1 1 110px; padding:12px; background:var(--surface-2); border-radius:8px; }
.score-hit strong { display:block; font-size:1.4rem; }
"#;
pub const JS: &str = "";

pub fn router() -> Router<AppState> {
    Router::new().route("/scores/{id}", get(detail)).route("/scores/{id}/download", get(download))
}

async fn visible_score(app: &AppState, viewer: &Viewer, id: i64) -> Result<(ScoreRow, bool), SiteError> {
    let score = scores::by_id(&app.db, id).await?.ok_or(SiteError::NotFound)?;
    let owner = users::by_id(&app.db, score.user_id).await?.ok_or(SiteError::NotFound)?;
    let restricted = owner.privileges & users::privileges::UNRESTRICTED == 0;
    if restricted && !viewer.0.as_ref().is_some_and(|v| v.is_admin()) {
        return Err(SiteError::NotFound);
    }
    Ok((score, restricted))
}

/// Hit-result names are ruleset-specific in lazer; retain every supplied result.
pub fn hit_counts(score: &ScoreRow) -> Vec<(String, i64)> {
    if score.client == scores::LAZER
        && let Some(value) = score.statistics_json.as_deref().and_then(|s| serde_json::from_str::<Value>(s).ok())
        && let Some(object) = value.as_object()
    {
        let order = [
            "perfect",
            "great",
            "good",
            "ok",
            "meh",
            "miss",
            "large_tick_hit",
            "small_tick_hit",
            "large_tick_miss",
            "small_tick_miss",
            "slider_tail_hit",
            "slider_tail_miss",
            "ignore_hit",
            "ignore_miss",
        ];
        let mut hits = Vec::new();
        for key in order {
            let fallback = match key {
                "great" => Some(score.n300),
                "ok" => Some(score.n100),
                "meh" => Some(score.n50),
                "miss" => Some(score.nmiss),
                _ => None,
            };
            if let Some(n) = object.get(key).and_then(Value::as_i64).or(fallback) {
                hits.push((key.replace('_', " "), n));
            }
        }
        if !hits.is_empty() {
            return hits;
        }
    }
    vec![
        ("300".into(), score.n300),
        ("100".into(), score.n100),
        ("50".into(), score.n50),
        ("miss".into(), score.nmiss),
        ("geki".into(), score.ngeki),
        ("katu".into(), score.nkatu),
    ]
}

pub fn leaderboard_hits(score: &ScoreRow) -> String {
    let json = score.statistics_json.as_deref().and_then(|s| serde_json::from_str::<Value>(s).ok());
    let get = |key: &str, fallback: i64| json.as_ref().and_then(|v| v[key].as_i64()).unwrap_or(fallback);
    format!("{} / {} / {} / {}", get("great", score.n300), get("ok", score.n100), get("meh", score.n50), get("miss", score.nmiss))
}

pub fn leaderboard_row(score: &ScoreRow, rank: i64) -> Markup {
    html! {
        tr {
            td { a href={ "/scores/" (score.id) } { "#" (rank) } }
            td { (fmt::grade(&score.grade, score.passed)) }
            td.num { a href={ "/scores/" (score.id) } { (fmt::number(score.score)) } }
            td { (fmt::accuracy(score.accuracy)) }
            td { (fmt::number(score.max_combo)) "×" }
            td { (leaderboard_hits(score)) }
            td { (fmt::pp(score.pp)) }
            td { (fmt::mods(score)) }
            td { (fmt::user_link(score.user_id, &score.username, &score.country)) }
            td { (fmt::ago(score.created_at)) }
        }
    }
}

async fn detail(State(app): State<AppState>, viewer: Viewer, Path(id): Path<i64>) -> PageResult {
    let (score, restricted) = visible_score(&app, &viewer, id).await?;
    let map = app.beatmaps.by_id(score.beatmap_id).await?.ok_or(SiteError::NotFound)?;
    let best = if map.has_leaderboard() {
        scores::personal_best(&app.db, &score.beatmap_md5, score.mode as u8, &score.client, score.user_id, None).await?
    } else {
        None
    };
    let exact =
        chrono::DateTime::from_timestamp(score.created_at, 0).map(|d| d.format("%Y-%m-%d %H:%M:%S UTC").to_string()).unwrap_or_default();
    let cover = fmt::beatmap_cover(map.set_id);
    let body = html! {
            a href=(fmt::beatmap_url(&map)) {
                img.score-map-cover src=(cover) alt="";
            }
            p.muted { (map.artist) " — " (fmt::mode_name(score.mode)) }
            h1 { a href=(fmt::beatmap_url(&map)) { (map.title) } }
            p { "[" (map.version) "] · mapped by " (map.creator) }
            section.card {
                div.score-player {
                    (fmt::avatar(score.user_id, 64))
                    div { (fmt::user_link(score.user_id, &score.username, &score.country)) p.muted { (fmt::ago(score.created_at)) } }
                    (fmt::grade(&score.grade, score.passed))
                }
                div.stats {
                    (stat("Score", fmt::number(score.score)))
                    (stat("Accuracy", fmt::accuracy(score.accuracy)))
                    (stat("Max combo", format!("{} / {}×", fmt::number(score.max_combo), fmt::number(map.max_combo))))
                    (stat("Performance", fmt::pp(score.pp)))
                }
                div.score-result {
                    (fmt::client_badge(&score.client))
                    span.muted { "Version " @if score.client_version.is_empty() { "unknown" } @else { (score.client_version) } }
                    span.badge { @if score.passed { "Passed" } @else { "Failed" } }
                    (fmt::mods(&score))
                }
                @for settings in mod_settings(&score) { p.muted { (settings) } }
                p.muted { (exact) }
                @if score.unranked { div.notice { "This score is unranked: it does not count towards leaderboards or performance rankings." } }
                @if let Some((best, rank)) = &best {
                    @if best.id == score.id { p { "Personal best · " strong { "#" (rank) } " on the " (score.client) " leaderboard" } }
                }
                h2 { "Hit results" }
                div.score-hits {
                    @for (name, count) in hit_counts(&score) { div.score-hit { strong { (fmt::number(count)) } span.muted { (name) } } }
                }
                @if score.has_replay { p.score-result { a.button href={ "/scores/" (score.id) "/download" } { "Download replay" } } }
            }
    };
    let title = format!("{}’s score", score.username);
    let preview_title = (!restricted).then(|| format!("{} on {} – {} [{}]", score.username, map.artist, map.title, map.version));
    let meta = preview_title.as_deref().map(|title| PageMeta {
        title,
        description: format!(
            "{} · {} · {} score · {} · {}× combo · {}",
            fmt::grade_label(&score.grade, score.passed),
            fmt::pp(score.pp),
            fmt::number(score.score),
            fmt::accuracy(score.accuracy),
            fmt::number(score.max_combo),
            fmt::mods_text(&score),
        ),
        url: format!("{}/scores/{id}", crate::web::base_url(&app.config)),
        image: cover,
        image_size: None,
        kind: "website",
        card: "summary_large_image",
        theme_color: None,
    });
    Ok(layout_with_meta(&app, &viewer, &title, meta, body))
}

fn mod_settings(score: &ScoreRow) -> Vec<String> {
    let Some(Value::Array(mods)) = score.mods_json.as_deref().and_then(|s| serde_json::from_str::<Value>(s).ok()) else {
        return Vec::new();
    };
    mods.iter()
        .filter_map(|m| {
            let settings = m["settings"].as_object().filter(|s| !s.is_empty())?;
            let label = m["acronym"].as_str().unwrap_or("Mod");
            let values = settings.iter().map(|(k, v)| format!("{}: {v}", k.replace('_', " "))).collect::<Vec<_>>().join(", ");
            Some(format!("{label} — {values}"))
        })
        .collect()
}

fn stat(label: &str, value: String) -> Markup {
    html! { div.stat { div.label { (label) } div.value { (value) } } }
}

fn replay_filename(player: &str, artist: &str, title: &str, diff: &str, timestamp: i64) -> String {
    let date = chrono::DateTime::from_timestamp(timestamp, 0).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default();
    format!("{player} - {artist} - {title} [{diff}] ({date}).osr")
        .chars()
        .map(|c| if c.is_ascii() && !c.is_control() && !r#"/\:"<>|?*"#.contains(c) { c } else { '_' })
        .collect()
}

async fn download(State(app): State<AppState>, viewer: Viewer, Path(id): Path<i64>) -> Result<Response, SiteError> {
    let (score, _) = visible_score(&app, &viewer, id).await?;
    let data = scores::replay_bytes(&app, &score).await?.ok_or(SiteError::NotFound)?;
    let map = app.beatmaps.by_id(score.beatmap_id).await?.ok_or(SiteError::NotFound)?;
    let name = replay_filename(&score.username, &map.artist, &map.title, &map.version, score.created_at);
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-osu-replay".to_owned()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
        ],
        data,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_cannot_escape_attachment_header() {
        let name = replay_filename("Player", "a/b", "x\"\r\n", "hard\\?", 0);
        assert!(name.ends_with("(1970-01-01).osr"));
        assert!(!name.contains(['/', '\\', '"', '\r', '\n', '?']));
    }
}
