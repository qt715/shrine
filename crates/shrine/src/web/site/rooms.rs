//! Persisted lazer room history. Stable matches are intentionally not archived.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::{
    Router,
    extract::{Path, Query, State},
    routing::get,
};
use maud::{Markup, html};
use serde::Deserialize;

use super::{PageResult, SiteError, fmt, layout, session::Viewer};
use crate::{beatmaps::Beatmap, scores::ScoreRow, signalr::multiplayer::model::Room, state::AppState, users};

pub const CSS: &str = r#"
.room-list{list-style:none;padding:0;margin:0}.room-row{display:flex;gap:16px;align-items:center;padding:16px 0;border-bottom:1px solid var(--border)}.room-row:last-child{border-bottom:0}.room-row-main{flex:1;min-width:0}.room-name{font-weight:650;overflow-wrap:anywhere}.room-meta{display:flex;flex-wrap:wrap;gap:8px;align-items:center;color:var(--muted);font-size:.85rem;margin-top:6px}.room-heading{display:flex;align-items:center;gap:12px;flex-wrap:wrap;margin-bottom:18px}.room-heading h1{margin:0}.room-person{display:flex;align-items:center;gap:10px}.room-people{display:flex;flex-wrap:wrap;gap:18px}.room-filter{display:flex;align-items:center;gap:10px;margin-bottom:18px;flex-wrap:wrap}.room-filter label{margin:0}.room-empty{text-align:center;padding:40px 16px}.room-good{color:var(--good)}.room-bad{color:var(--bad)}.room-map{margin-bottom:28px}.room-map h3{line-height:1.6}.room-rounds td{min-width:160px}.room-result{font-weight:650}.room-description{white-space:pre-wrap;overflow-wrap:anywhere}.room-player{min-width:0}.room-player .value{font-size:1.1rem}@media(max-width:600px){.room-row{align-items:flex-start;gap:8px}.room-row> .badge{font-size:.65rem}.room-players{grid-template-columns:1fr}.room-heading h1{font-size:1.45rem}.room-list .room-meta{gap:5px}.room-map .table-scroll{margin-inline:-10px}}
"#;
pub const JS: &str = "";

pub fn router() -> Router<AppState> {
    Router::new().route("/multiplayer/rooms", get(index)).route("/multiplayer/rooms/{id}", get(detail))
}

pub struct RoomSummary {
    pub id: i64,
    pub name: String,
    pub kind: &'static str,
    pub starts: i64,
    pub participants: usize,
    pub ended: bool,
    pub maps: usize,
    pub host: Markup,
    pub result: Option<String>,
}

fn kind(room: &Room) -> &'static str {
    match room.settings.kind {
        4 => "Ranked play",
        3 => "Quick play",
        0 => "Playlists",
        2 => "Team multiplayer",
        _ => "Multiplayer",
    }
}

fn ended(room: &Room) -> bool {
    room.state == 3 || room.ends.is_some_and(|end| end <= crate::online::now())
}

async fn person(app: &AppState, id: i32) -> anyhow::Result<Markup> {
    Ok(match users::by_id(&app.db, i64::from(id)).await? {
        Some(user) if user.privileges & 1 != 0 => fmt::user_link(user.id, &user.username, &user.country),
        _ => html! { span.muted { "Unavailable player" } },
    })
}

async fn summary(app: &AppState, room: &Room, user: Option<i32>) -> anyhow::Result<RoomSummary> {
    let result = user.and_then(|id| {
        room.matchmaking.as_ref().and_then(|m| {
            m.players.get(&id).map(|p| {
                let outcome = if m.winner == Some(id) { "Won · " } else { "" };
                format!("{outcome}{} ({:+}) rating", p.after, p.after - p.rating)
            })
        })
    });
    Ok(RoomSummary {
        id: room.id,
        name: room.settings.name.clone(),
        kind: kind(room),
        starts: room.starts,
        participants: room.everyone().len(),
        ended: ended(room),
        maps: room.playlist.len(),
        host: person(app, room.host).await?,
        result,
    })
}

/// Rooms `user_id` participated in, newest first. Old, incompatible snapshots are skipped.
pub async fn user_rooms(app: &AppState, user_id: i64, limit: i64) -> anyhow::Result<Vec<RoomSummary>> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT r.data FROM lazer_room_participants p JOIN lazer_rooms r ON r.id = p.room_id WHERE p.user_id = ? ORDER BY p.room_id DESC LIMIT ?",
    )
    .bind(user_id)
    .bind(limit)
    .fetch_all(&app.db)
    .await?;
    let mut rooms: Vec<Room> = rows.iter().filter_map(|data| serde_json::from_str(data).ok()).collect();
    rooms.sort_by_key(|r| std::cmp::Reverse((r.starts, r.id)));
    let mut result = Vec::new();
    for room in rooms.iter().take(limit.max(0) as usize) {
        result.push(summary(app, room, i32::try_from(user_id).ok()).await?);
    }
    Ok(result)
}

pub fn room_list(rooms: &[RoomSummary]) -> Markup {
    html! {
        @if rooms.is_empty() { p.muted { "No room history yet." } }
        @else { ul.room-list { @for room in rooms {
            li.room-row {
                div.room-row-main {
                    a.room-name href={ "/multiplayer/rooms/" (room.id) } { (room.name) }
                    div.room-meta {
                        span.badge { (room.kind) } (fmt::ago(room.starts))
                        span { (room.participants) " participants" }
                        span { (room.maps) " maps" }
                        span { "Hosted by " (room.host) }
                    }
                    @if let Some(result) = &room.result { p.room-result { (result) } }
                }
                span.badge { @if room.ended { "Ended" } @else { "Active" } }
            }
        } } }
    }
}

#[derive(Default, Deserialize)]
struct Filters {
    tab: Option<String>,
    kind: Option<String>,
    page: Option<i64>,
}

async fn index(State(app): State<AppState>, viewer: Viewer, Query(q): Query<Filters>) -> PageResult {
    let tab = if q.tab.as_deref() == Some("ended") { "ended" } else { "active" };
    let filter = q.kind.as_deref().unwrap_or("all");
    let page = q.page.unwrap_or(1).clamp(1, 100_000);
    let kinds: &[i64] = match filter {
        "multiplayer" => &[1, 2],
        "playlists" => &[0],
        "ranked" => &[4],
        "quick" => &[3],
        _ => &[],
    };
    let kinds = serde_json::to_string(kinds).unwrap_or_default();
    // `ended()` in SQL, so only the requested page is read and deserialised.
    let data: Vec<String> = sqlx::query_scalar(
        "SELECT data FROM lazer_rooms
         WHERE json_valid(data)
           AND (json_extract(data, '$.state') = 3 OR coalesce(json_extract(data, '$.ends') <= unixepoch(), 0)) = ?1
           AND (json_array_length(?2) = 0 OR json_extract(data, '$.settings.kind') IN (SELECT value FROM json_each(?2)))
         ORDER BY starts DESC, id DESC LIMIT 21 OFFSET ?3",
    )
    .bind(tab == "ended")
    .bind(&kinds)
    .bind((page - 1) * 20)
    .fetch_all(&app.db)
    .await?;
    let more = data.len() > 20;
    // Rows stored by older, incompatible builds are skipped rather than breaking the list.
    let rooms: Vec<Room> = data.iter().take(20).filter_map(|d| serde_json::from_str(d).ok()).collect();
    let mut summaries = Vec::new();
    for room in &rooms {
        summaries.push(summary(&app, room, None).await?);
    }
    Ok(layout(
        &app,
        &viewer,
        "Multiplayer rooms",
        html! {
            h1 { "Multiplayer rooms" }
            p.muted { "Shared maps, friendly competition, and every round along the way." }
            nav.tabs aria-label="Room status" {
                @for (value, label) in [("active", "Active"), ("ended", "Ended")] {
                    a class=(if tab == value { "active" } else { "" }) href={ "?tab=" (value) "&kind=" (filter) } { (label) }
                }
            }
            form.room-filter method="get" {
                input type="hidden" name="tab" value=(tab);
                label for="room-kind" { "Room type" }
                select id="room-kind" name="kind" {
                    @for (value, label) in [("all","All rooms"),("multiplayer","Multiplayer"),("playlists","Playlists"),("ranked","Ranked play"),("quick","Quick play")] {
                        option value=(value) selected[filter == value] { (label) }
                    }
                }
                button type="submit" { "Filter" }
            }
            section.card {
                @if summaries.is_empty() {
                    div.room-empty { h2 { @if tab == "ended" { "No completed rooms" } @else { "The lobby is quiet" } }
                        p.muted { @if tab == "ended" { "Completed lazer rooms will appear here. Try another room type." } @else { "Create or join a room in osu!lazer to start playing together." } }
                    }
                } @else { (room_list(&summaries)) }
            }
            (fmt::pagination(page, more, |p| format!("?tab={tab}&kind={filter}&page={p}")))
            p.muted { "Lazer room history. Stable multiplayer matches are not archived." }
        },
    ))
}

fn item_mods(value: &serde_json::Value) -> Markup {
    html! { span.mods {
        @if let Some(mods) = value.as_array() {
            @if mods.is_empty() { span.muted { "None" } }
            @for item in mods {
                @if let Some(acronym) = item.get("acronym").and_then(|v| v.as_str()).or_else(|| item.as_str()) {
                    span.mod title=(item.to_string()) { (acronym) }
                }
            }
        } @else { span.muted { "None" } }
    } }
}

fn map_title(maps: &HashMap<i64, Beatmap>, id: i64) -> Markup {
    match maps.get(&id) {
        Some(map) => fmt::beatmap_title(map),
        None => html! { span.muted { "Beatmap #" (id) " · metadata unavailable" } },
    }
}

#[derive(Default)]
struct Total {
    score: i64,
    completed: usize,
}

/// Each map contributes only that player's best attempt.
fn aggregate(attempts: impl IntoIterator<Item = (i64, i64, i64)>) -> Vec<(i64, Total)> {
    let mut best = BTreeMap::new();
    for (item, user, score) in attempts {
        best.entry((item, user)).and_modify(|v: &mut i64| *v = (*v).max(score)).or_insert(score);
    }
    let mut totals: BTreeMap<i64, Total> = BTreeMap::new();
    for ((_, user), score) in best {
        let total = totals.entry(user).or_default();
        total.score += score;
        total.completed += 1;
    }
    let mut totals: Vec<_> = totals.into_iter().collect();
    totals.sort_by_key(|(user, total)| (std::cmp::Reverse(total.score), *user));
    totals
}

async fn detail(State(app): State<AppState>, viewer: Viewer, Path(id): Path<i64>) -> PageResult {
    let data: String = sqlx::query_scalar("SELECT data FROM lazer_rooms WHERE id = ?")
        .bind(id)
        .fetch_optional(&app.db)
        .await?
        .ok_or(SiteError::NotFound)?;
    let room: Room = serde_json::from_str(&data).map_err(|_| SiteError::NotFound)?;
    let ids = room.everyone();
    let mut people = BTreeMap::new();
    for &uid in ids.iter().chain(std::iter::once(&room.host)) {
        if let std::collections::btree_map::Entry::Vacant(entry) = people.entry(uid) {
            entry.insert(person(&app, uid).await?);
        }
    }
    let mut maps = HashMap::new();
    for item in &room.playlist {
        if let std::collections::hash_map::Entry::Vacant(entry) = maps.entry(item.map)
            && let Ok(Some(map)) = app.beatmaps.by_id(item.map).await
        {
            entry.insert(map);
        }
    }
    let attempts: Vec<(i64, i64)> = sqlx::query_as("SELECT r.item_id, s.id FROM lazer_room_scores r JOIN scores s ON s.id = r.score_id JOIN users u ON u.id = s.user_id WHERE r.room_id = ? AND (u.privileges & 1) != 0 ORDER BY s.score DESC, s.id ASC").bind(id).fetch_all(&app.db).await?;
    let mut quick_round_maps: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    let mut results: BTreeMap<i64, Vec<ScoreRow>> = BTreeMap::new();
    for (item, score_id) in attempts {
        if let Some(score) = crate::scores::by_id(&app.db, score_id).await? {
            if room.settings.kind == 3
                && let Some(player) = room.matchmaking.as_ref().and_then(|m| m.players.get(&(score.user_id as i32)))
                && let Some(map) = room.playlist.iter().find(|entry| entry.id == item).map(|entry| entry.map)
            {
                for (&round, result) in &player.rounds {
                    if result.score == score.score
                        && result.combo == score.max_combo
                        && (result.accuracy - score.accuracy).abs() < 0.000_001
                    {
                        quick_round_maps.entry(round).or_default().insert(map);
                    }
                }
            }
            let rows = results.entry(item).or_default();
            if !rows.iter().any(|s| s.user_id == score.user_id) {
                rows.push(score);
            }
        }
    }
    let totals = aggregate(results.iter().flat_map(|(&item, scores)| scores.iter().map(move |s| (item, s.user_id, s.score))));
    let mut playlist: Vec<_> = room.playlist.iter().collect();
    playlist.sort_by_key(|item| (item.order, item.id));
    let status = if ended(&room) {
        "Ended"
    } else if room.state == 0 {
        "Active · idle"
    } else {
        "Active · playing"
    };
    let body = html! {
        p { a href="/multiplayer/rooms" { "← All rooms" } }
        section.card {
            div.room-heading { span.badge { (kind(&room)) } h1 { (room.settings.name) } span.badge { (status) } }
            div.room-person { (fmt::avatar(i64::from(room.host), 40)) div { span.muted { "Hosted by " } (people[&room.host]) } }
            @if !room.description.is_empty() { p.room-description { (room.description) } }
            @if !room.settings.password.is_empty() { p.muted { "Password-protected room" } }
            div.stats {
                div.stat { div.label { "Started" } div { (fmt::date(room.starts)) " · " (fmt::ago(room.starts)) } }
                div.stat { div.label { "Ended" } div { @if let Some(end) = room.ends { (fmt::date(end)) " · " (fmt::ago(end)) } @else { "—" } } }
                div.stat { div.label { "Duration" } div.value { (fmt::duration((room.ends.unwrap_or_else(crate::online::now) - room.starts).max(0))) } }
                div.stat { div.label { "Participants" } div.value { (ids.len()) } }
            }
        }
        @if let Some(m) = &room.matchmaking {
            section.card {
                div.room-heading { h2 { "Match results" } span.badge { @if m.rated { "Rated" } @else { "Unrated" } } span.muted { "Pool #" (m.pool) } }
                @if let Some(winner) = m.winner {
                    div.notice.ok { strong { "Winner · " } (people[&winner]) }
                } @else { p.muted { @if ended(&room) { "This match ended without a winner." } @else { "The match is still in progress." } } }
                div.grid.two.room-players {
                    @for (&uid, player) in &m.players {
                        div.stat.room-player {
                            div.room-person { (fmt::avatar(i64::from(uid), 48)) (people[&uid]) }
                            p.num { "Rating " (player.rating) " → " (player.after) " "
                                span class=(if player.after >= player.rating { "room-good" } else { "room-bad" }) { "(" (format!("{:+}", player.after - player.rating)) ")" }
                            }
                            div.value { @if room.settings.kind == 4 { (fmt::number(player.life)) " life" } @else { (player.wins) " round wins" } }
                            @if let Some(damage) = player.damage {
                                p.muted { "Latest damage: " (fmt::number(damage.damage)) " · life " (fmt::number(damage.old_life)) " → " (fmt::number(damage.new_life)) }
                            }
                        }
                    }
                }
                h3 { "Rounds" }
                @let rounds: BTreeSet<_> = m.players.values().flat_map(|p| p.rounds.keys().copied()).collect();
                // Ranked rooms begin with the card pool; played cards are appended as distinct items.
                @let pool_last = m.cards.values().map(|item| item.id).max().unwrap_or(0);
                @let round_maps: Vec<_> = room.playlist.iter().filter(|item| room.settings.kind != 4 || item.id > pool_last).collect();
                @if rounds.is_empty() { p.muted { "No rounds have been completed." } }
                @else {
                    div.table-scroll { table.room-rounds {
                        thead { tr { th { "Round / map" } @for uid in m.players.keys() { th { (people[uid]) } } } }
                        tbody { @for round in rounds {
                            tr {
                                td { strong { "Round " (round) } br;
                                    @if room.settings.kind == 4 {
                                        @if let Some(item) = usize::try_from(round - 1).ok().and_then(|n| round_maps.get(n)) { (map_title(&maps, item.map)) }
                                    } @else if let Some(candidates) = quick_round_maps.get(&round).filter(|maps| maps.len() == 1) {
                                        @for map in candidates { (map_title(&maps, *map)) }
                                    } @else { span.muted { "Map not recorded" } }
                                }
                                @for player in m.players.values() {
                                    td {
                                        @if let Some(score) = player.rounds.get(&round) {
                                            strong { "#" (score.placement) " · " (fmt::number(score.score)) }
                                            br; (fmt::accuracy(score.accuracy)) " · " (score.combo) "x"
                                        } @else { span.muted { "No submitted score" } }
                                        @if round == m.round && let Some(damage) = player.damage {
                                            br; span.muted { (fmt::number(damage.damage)) " damage taken" }
                                        }
                                    }
                                }
                            }
                        } }
                    } }
                    p.muted { "Damage is retained for the latest round only." }
                }
            }
        } @else {
            @if room.settings.kind == 0 {
                section.card { h2 { "Overall leaderboard" } p.muted { "The sum of each player's best score on every playlist item." }
                    @if totals.is_empty() { p.muted { "No scores submitted yet. Be the first to play the playlist." } }
                    @else { div.table-scroll { table { thead { tr { th { "#" } th { "Player" } th { "Total score" } th { "Maps played" } } }
                        tbody { @for (rank, (uid, total)) in totals.iter().enumerate() {
                            tr { td { (rank + 1) } td { @if let Some(score) = results.values().flatten().find(|s| s.user_id == *uid) { (fmt::user_link(*uid, &score.username, &score.country)) } }
                                td { (fmt::number(total.score)) } td { (total.completed) " / " (playlist.len()) } }
                        } }
                    } } }
                }
            }
            section.card {
                h2 { "Playlist" } p.muted { (playlist.len()) " maps · best attempt per player, per map" }
                @if playlist.is_empty() { p.muted { "No maps were recorded for this room." } }
                @for (index, item) in playlist.iter().enumerate() {
                    article.room-map {
                        h3 { (index + 1) ". " (map_title(&maps, item.map)) }
                        div.room-meta {
                            span { (fmt::mode_name(item.ruleset)) } span { "Required: " (item_mods(&item.required)) }
                            span { "Allowed: " (item_mods(&item.allowed)) }
                            @if let Some(played) = item.played { span { "Played " (fmt::ago(played)) } }
                            @else if item.expired { span { "Expired" } }
                            @else { span { "Not played yet" } }
                        }
                        @if let Some(scores) = results.get(&item.id) { (score_table(scores)) }
                        @else { p.muted { "No scores submitted for this map." } }
                    }
                }
            }
        }
        section.card { h2 { "Participants" }
            @if ids.is_empty() { p.muted { "No participants recorded." } }
            @else { div.room-people { @for uid in &ids { div.room-person { (fmt::avatar(i64::from(*uid), 32)) (people[uid]) } } } }
        }
    };
    Ok(layout(&app, &viewer, &room.settings.name, body))
}

fn score_table(scores: &[ScoreRow]) -> Markup {
    html! { div.table-scroll { table {
        thead { tr { th { "#" } th { "Player" } th { "Score" } th { "Accuracy" } th { "Combo" } th { "Mods" } th { "pp" } } }
        tbody { @for (rank, score) in scores.iter().enumerate() {
            tr { td { (rank + 1) } td { (fmt::user_link(score.user_id, &score.username, &score.country)) }
                td { a href={ "/scores/" (score.id) } { (fmt::number(score.score)) } }
                td { (fmt::accuracy(score.accuracy)) } td { (score.max_combo) "x" }
                td { (fmt::mods(score)) } td { (fmt::pp(score.pp)) }
            }
        } }
    } } }
}

#[cfg(test)]
mod tests {
    use super::{RoomSummary, aggregate, router, user_rooms};

    #[test]
    fn playlist_totals_use_best_attempt_per_item_and_keep_ties_stable() {
        let totals = aggregate([(1, 2, 100), (1, 2, 90), (1, 2, 120), (2, 2, 80), (1, 3, 200), (2, 4, 50)]);
        assert_eq!(
            totals.iter().map(|(id, t)| (*id, t.score, t.completed)).collect::<Vec<_>>(),
            vec![(2, 200, 2), (3, 200, 1), (4, 50, 1)]
        );
        assert!(aggregate([]).is_empty());
    }

    #[tokio::test]
    async fn room_history_comes_from_participants_and_lists_page_in_sql() {
        use crate::signalr::multiplayer::{
            self,
            model::{Item, Room, Settings, User},
        };
        use axum::body::{Body, to_bytes};
        use tower::ServiceExt;

        let mut config = crate::config::Config::example();
        config.data_dir = std::env::temp_dir().join(format!("shrine-test-rooms-{}", uuid::Uuid::new_v4()));
        let app = crate::state::App::new(config).await.unwrap();
        let item = Item {
            id: 1,
            owner: 1,
            map: 75,
            checksum: "abc".into(),
            ruleset: 0,
            required: serde_json::json!([]),
            allowed: serde_json::json!([]),
            expired: false,
            order: 1,
            played: None,
            stars: 3.5,
            freestyle: false,
        };
        let store = async |name: &str, kind: i64, starts: i64, ended: bool, users: &[i32], past: &[i32]| {
            let settings = Settings {
                name: name.into(),
                item: 1,
                password: String::new(),
                kind,
                queue: 0,
                auto_start: 0,
                auto_skip: false,
                max: None,
            };
            let mut room = Room::new(settings, vec![item.clone()], 1, "realtime".into());
            room.id = sqlx::query("INSERT INTO lazer_rooms (data) VALUES ('{}')").execute(&app.db).await.unwrap().last_insert_rowid();
            room.starts = starts;
            room.state = if ended { 3 } else { 0 };
            room.users = users.iter().map(|&id| User::new(id)).collect();
            room.participants = past.iter().copied().collect();
            multiplayer::persist(&app, &room).await.unwrap();
            room.id
        };
        let old = store("Old lobby", 1, 100, true, &[], &[7, 8]).await;
        let live = store("Live lobby", 2, 300, false, &[7], &[]).await;
        let playlist = store("Weekly playlist", 0, 200, false, &[], &[9]).await;

        let ids = |rooms: Vec<RoomSummary>| rooms.into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(user_rooms(&app, 7, 10).await.unwrap()), vec![live, old], "current users and past participants, newest first");
        assert_eq!(ids(user_rooms(&app, 9, 10).await.unwrap()), vec![playlist]);
        assert!(user_rooms(&app, 10, 10).await.unwrap().is_empty());

        let page = |path: &'static str| {
            let web = router().with_state(app.clone());
            async move {
                let response = web.oneshot(axum::http::Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
                String::from_utf8(to_bytes(response.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
            }
        };
        let active = page("/multiplayer/rooms").await;
        assert!(active.find("Live lobby").unwrap() < active.find("Weekly playlist").unwrap(), "newest start first");
        assert!(!active.contains("Old lobby"));
        let ended = page("/multiplayer/rooms?tab=ended").await;
        assert!(ended.contains("Old lobby") && !ended.contains("Live lobby"));
        let playlists = page("/multiplayer/rooms?kind=playlists").await;
        assert!(playlists.contains("Weekly playlist") && !playlists.contains("Live lobby"));
    }
}
