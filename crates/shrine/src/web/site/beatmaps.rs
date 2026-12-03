//! Cached beatmap catalogue and per-client leaderboards.

use axum::{
    Router,
    extract::{Path, Query, State},
    response::Redirect,
    routing::get,
};
use maud::{Markup, html};
use serde::Deserialize;
use sqlx::FromRow;

use super::{PageResult, SiteError, fmt, layout, session::Viewer};
use crate::{beatmaps::Beatmap, scores, state::AppState};

pub const CSS: &str = r#"
.map-filters { display:flex; flex-wrap:wrap; gap:12px; align-items:end; }
.map-filters label { margin:0; flex:1 1 140px; }
.map-filters label:first-child { flex:3 1 230px; }
.map-filters input,.map-filters select { width:100%; }
.map-catalogue { display:grid; grid-template-columns:repeat(auto-fill,minmax(min(290px,100%),1fr)); gap:20px; }
.map-tile { padding:0; overflow:hidden; margin:0; }
.map-tile img { display:block; width:100%; height:135px; object-fit:cover; background:var(--surface-2); }
.map-tile-body { padding:16px; }
.map-tile h2 { margin:4px 0 10px; font-size:1.15rem; }
.map-tile h2 a { color:var(--fg); }
.map-tile-meta { display:flex; gap:10px; flex-wrap:wrap; margin-top:14px; color:var(--muted); font-size:.85rem; }
.map-cover { width:100%; height:230px; object-fit:cover; border-radius:var(--radius); background:var(--surface-2); margin-bottom:20px; }
.map-actions { display:flex; gap:16px; align-items:center; flex-wrap:wrap; margin-top:20px; }
.map-difficulties { display:flex; flex-wrap:wrap; gap:8px; margin:18px 0; }
.map-difficulties a { display:block; padding:10px 14px; border:1px solid var(--border); background:var(--surface); border-radius:8px; }
.map-difficulties a.active { border-color:var(--accent); background:var(--surface-2); }
.map-difficulties small { display:block; color:var(--muted); }
.map-tags { overflow-wrap:anywhere; }
.map-leaderboard table { min-width:960px; }
@media(max-width:500px) { .map-cover { height:155px; } .map-actions { gap:12px; } }
"#;
pub const JS: &str = r#"
(() => {
  if (!document.querySelector('[data-beatmapset]')) return;
  const match = location.hash.match(/^#(?:(osu|taiko|fruits|catch|mania)\/)?(\d+)$/);
  if (!match) return;
  const url = new URL(location.href);
  url.searchParams.set('b', match[2]);
  if (match[1]) url.searchParams.set('mode', match[1] === 'catch' ? 'fruits' : match[1]);
  url.hash = '';
  location.replace(url.href);
})();
"#;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/b/{id}", get(beatmap))
        .route("/beatmaps/{id}", get(beatmap))
        .route("/s/{id}", get(set_redirect))
        .route("/beatmapsets", get(catalogue))
        .route("/beatmapsets/{id}", get(detail))
}

async fn beatmap(State(app): State<AppState>, Path(id): Path<i64>) -> Result<Redirect, SiteError> {
    let map = app.beatmaps.by_id(id).await?.ok_or(SiteError::NotFound)?;
    Ok(Redirect::permanent(&fmt::beatmap_url(&map)))
}

async fn set_redirect(Path(id): Path<i64>) -> Redirect {
    Redirect::permanent(&format!("/beatmapsets/{id}"))
}

#[derive(Default, Deserialize)]
struct CatalogueQuery {
    #[serde(default)]
    q: String,
    status: Option<String>,
    mode: Option<String>,
    page: Option<i64>,
}

#[derive(FromRow)]
struct SetCard {
    set_id: i64,
    artist: String,
    title: String,
    creator: String,
    status: i64,
    difficulties: i64,
    plays: i64,
}

fn status_filter(status: &str) -> Result<Option<i64>, SiteError> {
    match status {
        "any" => Ok(None),
        "ranked" => Ok(Some(1)),
        "loved" => Ok(Some(4)),
        "qualified" => Ok(Some(3)),
        "pending" => Ok(Some(0)),
        "graveyard" => Ok(Some(-2)),
        _ => Err(SiteError::BadRequest("Unknown beatmap status.".into())),
    }
}

fn requested_mode(value: Option<&str>) -> Result<Option<i64>, SiteError> {
    value
        .filter(|s| !s.is_empty())
        .map(|s| fmt::parse_mode(s).ok_or_else(|| SiteError::BadRequest("Unknown game mode.".into())))
        .transpose()
}

fn catalogue_url(q: &CatalogueQuery, page: i64) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("q", &q.q).append_pair("status", q.status.as_deref().unwrap_or("any"));
    if let Some(mode) = &q.mode {
        query.append_pair("mode", mode);
    }
    query.append_pair("page", &page.to_string());
    format!("/beatmapsets?{}", query.finish())
}

async fn catalogue(State(app): State<AppState>, viewer: Viewer, Query(q): Query<CatalogueQuery>) -> PageResult {
    let page = q.page.unwrap_or(1).clamp(1, 100_000);
    let status = status_filter(q.status.as_deref().unwrap_or("any"))?;
    let mode = requested_mode(q.mode.as_deref())?;
    let cards: Vec<SetCard> = sqlx::query_as(
        "WITH sets AS (
          SELECT b.set_id, MIN(b.artist) artist, MIN(b.title) title, MIN(b.creator) creator,
                 MAX(b.status) status, COUNT(*) difficulties, MAX(b.fetched_at) fetched_at
          FROM beatmaps b GROUP BY b.set_id
         )
         SELECT sets.*, (SELECT COUNT(*) FROM scores s JOIN beatmaps b ON b.id=s.beatmap_id WHERE b.set_id=sets.set_id) plays
         FROM sets
         WHERE EXISTS(SELECT 1 FROM beatmaps b WHERE b.set_id=sets.set_id
           AND (? IS NULL OR b.status=? OR (?=1 AND b.status=2))
           AND (? IS NULL OR b.mode=?)
           AND (?='' OR instr(lower(b.artist || ' ' || b.title || ' ' || b.creator || ' ' || b.version), lower(?))>0))
         ORDER BY (SELECT MAX(s.created_at) FROM scores s JOIN beatmaps b ON b.id=s.beatmap_id WHERE b.set_id=sets.set_id) DESC,
                  fetched_at DESC, sets.set_id DESC LIMIT 25 OFFSET ?",
    )
    .bind(status)
    .bind(status)
    .bind(status)
    .bind(mode)
    .bind(mode)
    .bind(q.q.trim())
    .bind(q.q.trim())
    .bind((page - 1) * 24)
    .fetch_all(&app.db)
    .await?;
    let has_next = cards.len() > 24;
    Ok(layout(
        &app,
        &viewer,
        "Beatmaps",
        html! {
            h1 { "Beatmaps" }
            p.muted { "Explore the maps played on Shrine. Most recently played sets appear first." }
            form.card.map-filters method="get" action="/beatmapsets" {
                label { span { "Search maps" } input type="search" name="q" value=(q.q) placeholder="Artist, title, mapper or difficulty"; }
                label { span { "Status" } select name="status" {
                    @for (value, label) in [("any","Any status"),("ranked","Ranked / Approved"),("loved","Loved"),("qualified","Qualified"),("pending","Pending"),("graveyard","Graveyard")] {
                        option value=(value) selected[q.status.as_deref().unwrap_or("any")==value] { (label) }
                    }
                } }
                label { span { "Game mode" } select name="mode" {
                    option value="" selected[mode.is_none()] { "All modes" }
                    @for m in 0..4 { option value=(fmt::mode_slug(m)) selected[mode==Some(m)] { (fmt::mode_name(m)) } }
                } }
                button type="submit" { "Find maps" }
            }
            @if cards.is_empty() {
                section.card { h2 { "No maps found" } p.muted { "Try another search or filter. Maps are added here when players discover them in osu!." } a href="/beatmapsets" { "Clear filters" } }
            } @else {
                div.map-catalogue {
                    @for set in cards.iter().take(24) {
                        article.card.map-tile {
                            a href={ "/beatmapsets/" (set.set_id) } { img src={ "https://assets.ppy.sh/beatmaps/" (set.set_id) "/covers/card.jpg" } alt=""; }
                            div.map-tile-body {
                                div.muted { (set.artist) }
                                h2 { a href={ "/beatmapsets/" (set.set_id) } { (set.title) } }
                                p.muted { "mapped by " (set.creator) }
                                (fmt::status_badge(set.status))
                                div.map-tile-meta { span { (set.difficulties) @if set.difficulties==1 { " difficulty" } @else { " difficulties" } } span { (fmt::number(set.plays)) " server plays" } }
                            }
                        }
                    }
                }
            }
            (fmt::pagination(page, has_next, |p| catalogue_url(&q, p)))
        },
    ))
}

#[derive(Deserialize)]
struct DetailQuery {
    b: Option<i64>,
    client: Option<String>,
    mode: Option<String>,
}

fn map_url(set: i64, beatmap: i64, mode: i64, client: &str) -> String {
    format!("/beatmapsets/{set}?b={beatmap}&mode={}&client={client}", fmt::mode_slug(mode))
}

fn stat(label: &str, value: impl std::fmt::Display) -> Markup {
    html! { div.stat { div.label { (label) } div.value { (value) } } }
}

async fn detail(State(app): State<AppState>, viewer: Viewer, Path(id): Path<i64>, Query(q): Query<DetailQuery>) -> PageResult {
    let set = app.beatmaps.set_json_arc(id).await?.ok_or(SiteError::NotFound)?;
    let mut conn = app.db.acquire().await?;
    let maps: Vec<Beatmap> =
        sqlx::query_as("SELECT * FROM beatmaps WHERE set_id=? ORDER BY stars DESC, id").bind(id).fetch_all(&mut *conn).await?;
    let mode = requested_mode(q.mode.as_deref())?;
    let selected = if let Some(b) = q.b {
        maps.iter().find(|m| m.id == b).ok_or(SiteError::NotFound)?
    } else {
        maps.iter().find(|m| mode.is_none_or(|mode| mode == m.mode)).or_else(|| maps.first()).ok_or(SiteError::NotFound)?
    };
    let mode = mode.unwrap_or(selected.mode);
    if mode != selected.mode && selected.mode != 0 {
        return Err(SiteError::BadRequest("Only osu!standard difficulties can be converted to another game mode.".into()));
    }
    let has_stable: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM best_scores b JOIN users u ON u.id=b.user_id WHERE b.beatmap_md5=? AND b.mode=? AND b.client='stable' AND (u.privileges & 1)=1)",
    )
    .bind(&selected.md5)
    .bind(mode)
    .fetch_one(&mut *conn)
    .await?;
    let client = q.client.as_deref().unwrap_or(if has_stable { scores::STABLE } else { scores::LAZER });
    if !matches!(client, scores::STABLE | scores::LAZER) {
        return Err(SiteError::BadRequest("Unknown score client.".into()));
    }
    let rows = if selected.has_leaderboard() {
        scores::leaderboard_conn(&mut conn, &selected.md5, mode as u8, client, &scores::Scope::Global, 50).await?
    } else {
        Vec::new()
    };
    let personal = if selected.has_leaderboard() {
        if let Some(session) = &viewer.0 {
            scores::personal_best_conn(&mut conn, &selected.md5, mode as u8, client, session.user.id, None).await?
        } else {
            None
        }
    } else {
        None
    };
    let (plays, passes): (i64, i64) = sqlx::query_as("SELECT COUNT(*), COALESCE(SUM(passed),0) FROM scores WHERE beatmap_md5=? AND mode=?")
        .bind(&selected.md5)
        .bind(mode)
        .fetch_one(&mut *conn)
        .await?;
    drop(conn);
    let json = set["beatmaps"].as_array().and_then(|maps| maps.iter().find(|b| b["id"].as_i64() == Some(selected.id)));
    Ok(layout(
        &app,
        &viewer,
        &format!("{} — {}", selected.artist, selected.title),
        html! {
            div data-beatmapset=(id) {
                img.map-cover src={ "https://assets.ppy.sh/beatmaps/" (id) "/covers/cover.jpg" } alt="";
                p.muted { (selected.artist) }
                h1 { (selected.title) }
                p { "mapped by " strong { (selected.creator) } " " (fmt::status_badge(selected.status)) }
                @if let Some(source) = set["source"].as_str().filter(|s| !s.is_empty()) { p.muted { "Source: " (source) } }
                @if let Some(tags) = set["tags"].as_str().filter(|s| !s.is_empty()) { p.muted.map-tags { "Tags: " (tags) } }
                div.map-actions {
                    a.button href={ "/d/" (id) } { "Download" }
                    a href={ "osu://dl/" (id) } { "Open in osu!" }
                    a href={ "https://osu.ppy.sh/beatmapsets/" (id) } target="_blank" rel="noopener" { "Official page ↗" }
                }
                h2 { "Difficulties" }
                nav.map-difficulties aria-label="Difficulty" {
                    @for map in &maps {
                        a class=(if map.id==selected.id {"active"} else {""}) href=(map_url(id,map.id,map.mode,client)) {
                            (map.version)
                            small { (fmt::mode_name(map.mode)) " · " (format!("{:.2}",map.stars)) " ★" }
                        }
                    }
                }
                section.card {
                    h2 { (selected.version) " · " (fmt::mode_name(mode)) }
                    @if mode != selected.mode { p.muted { "Converted difficulty. Map statistics below describe the original osu!standard difficulty." } }
                    div.stats {
                        (stat("Stars", format!("{:.2} ★", selected.stars)))
                        (stat("Length", fmt::duration(selected.total_length)))
                        (stat("BPM", format!("{:.1}", selected.bpm)))
                        (stat("CS / AR", format!("{:.1} / {:.1}",selected.cs,selected.ar)))
                        (stat("OD / HP", format!("{:.1} / {:.1}",selected.od,selected.hp)))
                        (stat("Max combo",format!("{}×",fmt::number(selected.max_combo))))
                        (stat("Server plays",fmt::number(plays)))
                        (stat("Server passes",fmt::number(passes)))
                        @if let Some(json) = json {
                            @if let Some(circles) = json["count_circles"].as_i64() { (stat("Circles",fmt::number(circles))) }
                            @if let Some(sliders) = json["count_sliders"].as_i64() { (stat("Sliders",fmt::number(sliders))) }
                        }
                    }
                }
                h2 { "Leaderboard" }
                nav.tabs aria-label="Score client" {
                    @for tab in [scores::STABLE,scores::LAZER] {
                        a class=(if client==tab {"active"} else {""}) href=(map_url(id,selected.id,mode,tab)) { (tab) }
                    }
                }
                p.muted { "Stable and lazer scores use different scoring systems, so each client has its own leaderboard." }
                @if !selected.has_leaderboard() {
                    div.notice { "This difficulty is not ranked. Scores are saved, but there is no leaderboard yet." }
                } @else {
                    @if rows.is_empty() {
                        section.card { h3 { "Be the first to play" } p.muted { "No ranked " (client) " scores yet for this difficulty and game mode." } }
                    } @else {
                        div.card.table-scroll.map-leaderboard {
                            table {
                                (leaderboard_header(client))
                                tbody { @for (i,score) in rows.iter().enumerate() { (super::scores::leaderboard_row(score,i as i64+1)) } }
                            }
                        }
                    }
                    @if let Some((score, rank)) = personal {
                        h3 { "Your personal best" }
                        div.card.table-scroll.map-leaderboard { table { (leaderboard_header(client)) tbody { (super::scores::leaderboard_row(&score,rank)) } } }
                    }
                }
            }
        },
    ))
}

fn leaderboard_header(client: &str) -> Markup {
    html! { thead { tr { th { "#" } th { "Grade" } th { "Score" } th { "Accuracy" } th { "Combo" } th { @if client==scores::LAZER { "Great / OK / Meh / Miss" } @else { "300 / 100 / 50 / Miss" } } th { "pp" } th { "Mods" } th { "Player" } th { "Date" } } } }
}
