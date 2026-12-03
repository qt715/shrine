use super::{PageMeta, PageResult, SiteError, Viewer, fmt, layout, layout_with_meta};
use crate::{
    beatmaps::Beatmap,
    fastdb::Arg,
    online::ModeStats,
    scores::ScoreRow,
    state::AppState,
    users::{self, privileges},
};
use axum::{
    Router,
    extract::{Path, Query, State},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use maud::{Markup, html};
use serde::Deserialize;
use sqlx::AssertSqlSafe;
use std::collections::HashMap;

pub const CSS: &str = r#"
.player-header{padding:0;overflow:hidden}.player-identity{display:flex;align-items:center;gap:24px;padding:18px 20px}.player-header h1{margin-bottom:6px}.player-header .badges{display:flex;gap:6px;flex-wrap:wrap;margin:8px 0}.player-about{white-space:pre-wrap;overflow-wrap:anywhere}.player-grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(240px,1fr));gap:12px}.player-tile{display:flex;align-items:center;gap:12px;padding:12px;border:1px solid var(--border);border-radius:8px}.profile-score{display:grid;grid-template-columns:42px minmax(0,1fr) auto;gap:12px;padding:14px 0;border-bottom:1px solid var(--border);align-items:center}.profile-score:last-child{border-bottom:0}.score-meta{display:flex;gap:8px;flex-wrap:wrap;align-items:center;margin-top:5px;font-size:.85rem;color:var(--muted)}.score-value{text-align:right;white-space:nowrap}.profile-score .map{overflow-wrap:anywhere}.empty-state{padding:20px 0;color:var(--muted)}.profile-grades{display:flex;flex-wrap:wrap;gap:20px;margin-top:18px}
.player-banner{display:block;width:100%;aspect-ratio:15/4;max-height:300px;object-fit:cover;background:var(--surface-2)}
.has-banner .player-identity{align-items:flex-end}.has-banner .player-identity>.avatar{margin-top:-56px;border:4px solid var(--surface);box-sizing:content-box}
.mode-summary{margin-top:18px}
@media(max-width:480px){.player-identity{gap:14px;align-items:flex-start}.player-identity>.avatar{width:80px;height:80px}.has-banner .player-identity>.avatar{margin-top:-40px}.profile-score{gap:7px;grid-template-columns:32px minmax(0,1fr) auto}.score-value{font-size:.85rem}}
"#;
pub const JS: &str = "";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/u/{id}", get(|Path(id): Path<String>| async move { Redirect::permanent(&format!("/users/{id}")) }))
        .route("/users", get(search))
        .route("/users/{user}", get(profile))
        .route("/users/{user}/{mode}", get(profile_mode))
}

#[derive(Default, Deserialize)]
struct Search {
    #[serde(default)]
    q: String,
}

async fn search(State(app): State<AppState>, viewer: Viewer, Query(query): Query<Search>) -> PageResult {
    let q = query.q.trim();
    let players: Vec<users::User> = if q.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as("SELECT * FROM users WHERE id != 1 AND (privileges & 1) = 1 AND instr(lower(username), lower(?)) > 0 ORDER BY username COLLATE NOCASE LIMIT 50")
            .bind(q).fetch_all(&app.db).await?
    };
    Ok(layout(
        &app,
        &viewer,
        "Players",
        html! {
            h1 { "Find your people" } p.muted { "Search the players who call this server home." }
            form.card method="get" action="/users" {
                label { span { "Player name" } input name="q" value=(q) placeholder="Search players…" maxlength="100"; }
                button type="submit" { "Search players" }
            }
            section.card {
                @if q.is_empty() { p.empty-state { "Enter a player name to start searching." } }
                @else {
                    h2 { "Search results" }
                    @if players.is_empty() { p.empty-state { "No players found. Try a different name." } }
                    @else { p.muted { (players.len()) " player(s)" @if players.len() == 50 { " · Showing the first 50 matches" } }
                        div.player-grid { @for player in &players { (player_tile(player)) } }
                    }
                }
            }
        },
    ))
}

pub(super) fn player_tile(player: &users::User) -> Markup {
    html! { div.player-tile { (fmt::avatar(player.id, 44)) div { (fmt::user_link(player.id, &player.username, &player.country)) div.muted { "Joined " (fmt::date(player.created_at)) } } } }
}

async fn profile(State(app): State<AppState>, viewer: Viewer, Path(user): Path<String>) -> Result<Response, SiteError> {
    render_profile(app, viewer, user, None).await
}
async fn profile_mode(
    State(app): State<AppState>,
    viewer: Viewer,
    Path((user, mode)): Path<(String, String)>,
) -> Result<Response, SiteError> {
    let mode = fmt::parse_mode(&mode).ok_or(SiteError::NotFound)?;
    render_profile(app, viewer, user, Some(mode)).await
}

async fn render_profile(app: AppState, viewer: Viewer, key: String, requested_mode: Option<i64>) -> Result<Response, SiteError> {
    let numeric = key.parse::<i64>().ok();
    let player = match numeric {
        Some(id) => users::by_id(&app.db, id).await?,
        None => users::by_name(&app.db, &key).await?,
    }
    .ok_or(SiteError::NotFound)?;
    let restricted = player.privileges & privileges::UNRESTRICTED == 0;
    if player.id == 1 || (restricted && !viewer.0.as_ref().is_some_and(|s| s.is_admin())) {
        return Err(SiteError::NotFound);
    }
    if numeric.is_none() || key != player.id.to_string() {
        let suffix = requested_mode.map(|m| format!("/{}", fmt::mode_slug(m))).unwrap_or_default();
        return Ok(Redirect::permanent(&format!("/users/{}{suffix}", player.id)).into_response());
    }
    let stats = crate::scoring::load_stats(&app, player.id).await?;
    // No mode in the URL: the overall view across every mode.
    let mode = requested_mode;
    let overall = overall_stats(&stats);
    let stat = mode.map_or(&overall, |m| &stats[m as usize]);
    let (country_rank, pinned, best, firsts, recent, favourites) = {
        let mut conn = app.db.acquire().await?;
        let country_rank = match mode {
            Some(mode) if stat.pp > 0.0 => app.boards.ranks(&mut *conn, (mode & 3) as u8).await?.country(stat.pp, &player.country),
            _ => 0,
        };
        let args = [Arg::Int(player.id), Arg::from(mode)];
        let pinned = ScoreRow::query(
            &app,
            "SELECT s.*, u.username, u.country FROM lazer_pins p JOIN scores s ON s.id=p.score_id JOIN users u ON u.id=s.user_id
             WHERE p.user_id=?1 AND s.user_id=?1 AND (?2 IS NULL OR s.mode=?2) ORDER BY s.pp DESC, s.id DESC LIMIT 50",
            &args,
        )?;
        // Two statements, not `?2 IS NULL OR mode = ?2`: a prepared statement gets one plan, and
        // each case needs its own index (user_best_pp_overall vs user_best_pp_rank) to avoid a sort.
        let best = ScoreRow::query(
            &app,
            if mode.is_some() {
                "SELECT s.*, u.username, u.country FROM user_best_pp bp JOIN scores s ON s.id=bp.score_id JOIN users u ON u.id=s.user_id
                 WHERE bp.user_id=?1 AND bp.mode=?2 ORDER BY bp.pp DESC, bp.score_id ASC LIMIT 50"
            } else {
                "SELECT s.*, u.username, u.country FROM user_best_pp bp JOIN scores s ON s.id=bp.score_id JOIN users u ON u.id=s.user_id
                 WHERE bp.user_id=?1 AND ?2 IS NULL ORDER BY bp.pp DESC, bp.score_id ASC LIMIT 50"
            },
            &args,
        )?;
        let firsts: Vec<ScoreRow> = if restricted {
            profile_scores(&mut conn, player.id, mode, "AND s.passed=1 AND s.unranked=0 AND NOT EXISTS (SELECT 1 FROM scores x JOIN users v ON v.id=x.user_id WHERE x.beatmap_md5=s.beatmap_md5 AND x.mode=s.mode AND x.client=s.client AND x.passed=1 AND x.unranked=0 AND (v.privileges & 1)=1 AND (x.score>s.score OR (x.score=s.score AND x.id<s.id))) ORDER BY s.created_at DESC LIMIT 50").await?
        } else {
            ScoreRow::query(
                &app,
                "SELECT s.*, u.username, u.country FROM map_firsts f JOIN scores s ON s.id=f.score_id JOIN users u ON u.id=s.user_id
                 WHERE f.user_id=?1 AND (?2 IS NULL OR f.mode=?2) ORDER BY f.created_at DESC LIMIT 50",
                &args,
            )?
        };
        // `mode IN (0, 1, 2, 3)` lets the (user_id, mode, created_at) index range over the last
        // day in each mode; with only the `?2 IS NULL OR` filter it walked every score the
        // player ever set.
        let recent = ScoreRow::query(
            &app,
            "SELECT s.*, u.username, u.country FROM scores s JOIN users u ON u.id=s.user_id
             WHERE s.user_id=?1 AND s.mode IN (0, 1, 2, 3) AND (?2 IS NULL OR s.mode=?2) AND s.created_at >= unixepoch()-86400
             ORDER BY s.created_at DESC, s.id DESC LIMIT 50",
            &args,
        )?;
        let favourites: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT f.set_id, COALESCE((SELECT b.artist FROM beatmaps b WHERE b.set_id=f.set_id LIMIT 1), json_extract(bs.data,'$.artist'), ''), COALESCE((SELECT b.title FROM beatmaps b WHERE b.set_id=f.set_id LIMIT 1), json_extract(bs.data,'$.title'), 'Beatmap set #' || f.set_id) FROM lazer_favourites f LEFT JOIN beatmapsets bs ON bs.id=f.set_id WHERE f.user_id=? ORDER BY f.set_id DESC")
            .bind(player.id).fetch_all(&mut *conn).await?;
        (country_rank, pinned, best, firsts, recent, favourites)
    };
    let maps = fmt::maps_for(&app, pinned.iter().chain(&best).chain(&firsts).chain(&recent).map(|s| s.beatmap_md5.as_str())).await?;
    let rooms = super::rooms::user_rooms(&app, player.id, 10).await?;
    let stable = app.online.stable(player.id32()).is_some();
    let lazer = app.online.lazer(player.id32()).is_some();
    let banner = crate::images::banner_url(&app, player.id);
    let country = crate::country::name(&player.country).unwrap_or("Unknown country");
    let scope = if mode.is_some() { "in this mode " } else { "" };
    let body = html! {
        @if restricted { div.notice.error { strong { "Restricted player" } " · This profile is only visible to administrators." } }
        header.card.player-header.has-banner[banner.is_some()] {
            @if let Some(url) = &banner { img.player-banner src=(url) alt=""; }
            div.player-identity {
                (fmt::avatar(player.id, 112))
                div { h1 { (player.username) } div { (fmt::flag(&player.country)) " " (country) }
                    div.badges { @for (bit, name) in [(privileges::OWNER,"Owner"),(privileges::ADMIN,"Admin"),(privileges::MODERATOR,"Moderator"),(privileges::SUPPORTER,"Supporter")] { @if player.privileges & bit != 0 { span.badge { (name) } } } }
                    div.muted { "Joined " (fmt::date(player.created_at)) " · "
                        @if stable || lazer { "Online now · " @if stable { (fmt::client_badge("stable")) } " " @if lazer { (fmt::client_badge("lazer")) } }
                        @else { "Last seen " (fmt::ago(player.last_seen)) }
                    }
                }
            }
        }
        nav.tabs aria-label="Game mode" {
            a href={ "/users/" (player.id) } class=[mode.is_none().then_some("active")] { "Overall" }
            @for m in 0..4 { a href={ "/users/" (player.id) "/" (fmt::mode_slug(m)) } class=[(mode == Some(m)).then_some("active")] { (fmt::mode_name(m)) } }
        }
        section.card {
            div.stats {
                @if mode.is_some() {
                    (stat_box("Global rank", if stat.pp > 0.0 { format!("#{}", fmt::number(stat.rank)) } else { "—".into() }))
                    (stat_box("Country rank", if stat.pp > 0.0 { format!("#{}", fmt::number(country_rank)) } else { "—".into() }))
                    (stat_box("Performance", fmt::pp(stat.pp)))
                    (stat_box("Accuracy", fmt::accuracy(stat.accuracy)))
                }
                (stat_box("Play count", fmt::number(stat.playcount)))
                (stat_box("Playtime", fmt::playtime(stat.playtime)))
                (stat_box("Ranked score", fmt::number(stat.ranked_score)))
                (stat_box("Total score", fmt::number(stat.total_score)))
                (stat_box("Max combo", format!("{}×", fmt::number(stat.max_combo))))
                (stat_box("Total hits", fmt::number(stat.total_hits)))
            }
            div.profile-grades { @for (grade, count) in [("XH",stat.count_xh),("X",stat.count_x),("SH",stat.count_sh),("S",stat.count_s),("A",stat.count_a)] { div { (fmt::grade(grade,true)) " " (fmt::number(count)) } } }
            @if mode.is_none() {
                div.table-scroll { table.mode-summary {
                    thead { tr { th { "Mode" } th.right { "Global rank" } th.right { "Performance" } th.right { "Accuracy" } th.right { "Play count" } } }
                    tbody { @for (m, s) in stats.iter().enumerate() {
                        tr { td { a href={ "/users/" (player.id) "/" (fmt::mode_slug(m as i64)) } { (fmt::mode_name(m as i64)) } }
                            td.right { @if s.pp > 0.0 { "#" (fmt::number(s.rank)) } @else { "—" } }
                            td.right { (fmt::pp(s.pp)) } td.right { (fmt::accuracy(s.accuracy)) } td.right { (fmt::number(s.playcount)) } }
                    } }
                } }
            }
        }
        section.card { h2 { "About" } @if player.userpage.trim().is_empty() { p.empty-state { "This player hasn't written an introduction yet." } } @else { div.player-about { (player.userpage) } } }
        (score_section("Pinned scores", &format!("No pinned scores {scope}yet."), &pinned, &maps, false, mode.is_none()))
        (score_section("Best performance", &format!("No ranked performance plays {scope}yet."), &best, &maps, mode.is_some(), mode.is_none()))
        (score_section("First places", &format!("No first-place scores {scope}yet."), &firsts, &maps, false, mode.is_none()))
        (score_section("Recent plays", &format!("No plays {scope}in the last 24 hours."), &recent, &maps, false, mode.is_none()))
        section.card { h2 { "Favourite beatmaps" }
            @if favourites.is_empty() { p.empty-state { "No favourite beatmaps yet." } }
            @else { div.player-grid { @for (id, artist, title) in &favourites { a.player-tile.map href={ "/beatmapsets/" (id) } { div { strong { (title) } div.muted { (artist) } } } } } }
        }
        section.card { h2 { "Multiplayer history" } @if rooms.is_empty() { p.empty-state { "No multiplayer rooms played yet." } } @else { (super::rooms::room_list(&rooms)) } }
    };
    let meta = (!restricted).then(|| {
        let base = crate::web::base_url(&app.config);
        let id = player.id;
        let mut url = format!("{base}/users/{id}");
        if let Some(m) = mode {
            url.push('/');
            url.push_str(fmt::mode_slug(m));
        }
        PageMeta {
            title: &player.username,
            description: profile_description(country, mode, stat, &stats),
            url,
            // The square avatar identifies the player in a compact card without cropping a wide banner.
            image: format!("{base}/a/{id}?v={}", app.avatar_version(id)),
            image_size: Some((256, 256)),
            kind: "profile",
            card: "summary",
            theme_color: None,
        }
    });
    Ok(layout_with_meta(&app, &viewer, &player.username, meta, body).into_response())
}

fn profile_description(country: &str, mode: Option<i64>, stat: &ModeStats, stats: &[ModeStats; 4]) -> String {
    let summary = |mode, stat: &ModeStats| {
        let rank = if stat.rank > 0 { format!("#{} global", fmt::number(stat.rank)) } else { "Unranked".into() };
        format!("{} · {rank} · {} · {}", fmt::mode_name(mode), fmt::pp(stat.pp), fmt::accuracy(stat.accuracy))
    };
    let plays = fmt::number(stat.playcount);
    if let Some(mode) = mode {
        return format!("{country} · {} · {plays} plays", summary(mode, stat));
    }
    let totals = format!("{country} · {plays} plays · {} played", fmt::playtime(stat.playtime));
    // Compare global ranks rather than pp across modes; without a rank, use plays.
    let best = stats
        .iter()
        .enumerate()
        .filter(|(_, s)| s.rank > 0 || s.playcount > 0)
        .min_by_key(|(_, s)| (s.rank == 0, s.rank, std::cmp::Reverse(s.playcount)));
    if let Some((mode, best)) = best { format!("{totals} · Best: {}", summary(mode as i64, best)) } else { totals }
}

fn stat_box(label: &str, value: String) -> Markup {
    html! { div.stat { div.label { (label) } div.value { (value) } } }
}

/// Totals across modes. pp, rank and accuracy aren't comparable between modes, so they stay
/// zero here and the overall view shows them per mode instead.
fn overall_stats(stats: &[ModeStats; 4]) -> ModeStats {
    let mut all = ModeStats::default();
    for s in stats {
        all.ranked_score += s.ranked_score;
        all.total_score += s.total_score;
        all.playcount += s.playcount;
        all.playtime += s.playtime;
        all.total_hits += s.total_hits;
        all.max_combo = all.max_combo.max(s.max_combo);
        all.count_xh += s.count_xh;
        all.count_x += s.count_x;
        all.count_sh += s.count_sh;
        all.count_s += s.count_s;
        all.count_a += s.count_a;
    }
    all
}

async fn profile_scores(conn: &mut sqlx::SqliteConnection, id: i64, mode: Option<i64>, tail: &str) -> Result<Vec<ScoreRow>, sqlx::Error> {
    sqlx::query_as(AssertSqlSafe(format!(
        "SELECT s.*, u.username, u.country FROM scores s JOIN users u ON u.id=s.user_id WHERE s.user_id=?1 AND (?2 IS NULL OR s.mode=?2) {tail}"
    )))
    .bind(id)
    .bind(mode)
    .fetch_all(conn)
    .await
}
fn weighted_pp(pp: f64, index: usize) -> f64 {
    pp * 0.95_f64.powi(index as i32)
}
fn score_section(
    title: &str,
    empty: &str,
    scores: &[ScoreRow],
    maps: &HashMap<String, Beatmap>,
    weighted: bool,
    show_mode: bool,
) -> Markup {
    html! { section.card { h2 { (title) }
        @if scores.is_empty() { p.empty-state { (empty) } }
        @else { div.score-list { @for (i, score) in scores.iter().enumerate() { (score_row(score, maps, weighted.then(|| weighted_pp(score.pp, i)), false, show_mode)) } } }
    } }
}
pub(super) fn score_row(
    score: &ScoreRow,
    maps: &HashMap<String, Beatmap>,
    weighted: Option<f64>,
    show_player: bool,
    show_mode: bool,
) -> Markup {
    html! { article.profile-score {
        div { (fmt::grade(&score.grade, score.passed)) }
        div {
            @if let Some(map) = maps.get(&score.beatmap_md5) { a.map href=(fmt::beatmap_url(map)) { (fmt::beatmap_title(map)) } }
            @else { a.map href={ "/beatmaps/" (score.beatmap_id) } { "Beatmap #" (score.beatmap_id) } }
            div.score-meta { @if show_mode { span.badge { (fmt::mode_name(score.mode)) } } (fmt::mods(score)) (fmt::client_badge(&score.client)) span { (fmt::accuracy(score.accuracy * 100.0)) } (fmt::ago(score.created_at))
                @if show_player { (fmt::user_link(score.user_id, &score.username, &score.country)) }
            }
        }
        div.score-value { a href={ "/scores/" (score.id) } { strong { (fmt::pp(score.pp)) } }
            @if let Some(pp) = weighted { div.muted { (fmt::pp(pp)) " weighted" } }
        }
    } }
}
#[cfg(test)]
mod tests {
    #[test]
    fn performance_weighting() {
        assert_eq!(super::weighted_pp(100.0, 0), 100.0);
        assert!((super::weighted_pp(100.0, 2) - 90.25).abs() < 1e-9);
    }
}
