use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::{Result, bail, ensure};
use serde_json::json;

use super::model::{Item, Matchmaking, RankedUser, Room, Settings};
use super::{
    Conn, Invocation, Writer, countdown, create, match_changed, notify, persist, settings_changed, start, stop_countdowns, user_notify,
    user_state,
};
use crate::state::AppState;

#[derive(Default)]
pub struct Queue {
    lobbies: BTreeMap<i32, i64>,
    waiting: BTreeMap<i64, Vec<i32>>,
    invitations: BTreeMap<i32, i64>,
    duels: BTreeMap<String, (i32, i32, i64)>,
    pools: BTreeMap<i64, Vec<Item>>,
}

#[derive(Clone)]
struct Pool {
    id: i64,
    ruleset: i64,
    variant: i64,
    stars: f64,
    kind: i64,
}
impl Pool {
    fn write(&self, w: &mut Writer) {
        w.array(5)
            .int(self.id)
            .int(self.ruleset)
            .int(self.variant)
            .str(&format!("{:.0}–{:.0} stars", self.stars, self.stars + 1.0))
            .int(self.kind);
    }
}
fn pools(app: &AppState) -> Vec<Pool> {
    let mut pools = Vec::new();
    if !app.config.matchmaking.enabled {
        return pools;
    }
    for kind in 0..=1 {
        for ruleset in 0..=3 {
            for (n, stars) in app.config.matchmaking.star_bands.iter().enumerate() {
                pools.push(Pool {
                    id: 1 + kind * 1000 + ruleset * 100 + n as i64,
                    ruleset,
                    variant: if ruleset == 3 { 4 } else { 0 },
                    stars: *stars,
                    kind,
                });
            }
        }
    }
    pools
}
fn pool(app: &AppState, id: i64) -> Result<Pool> {
    pools(app).into_iter().find(|p| p.id == id).ok_or_else(|| anyhow::anyhow!("Invalid matchmaking pool"))
}
fn queue_status(app: &AppState, user: i32, status: i64) {
    user_notify(app, user, "MatchmakingQueueStatusChanged", 1, |w| {
        w.union(status).array(0);
    });
}
async fn rating(app: &AppState, user: i32, pool: i64) -> Result<i64> {
    let rating: Option<f64> = sqlx::query_scalar("SELECT rating FROM lazer_matchmaking_ratings WHERE user_id = ? AND pool_id = ?")
        .bind(user)
        .bind(pool)
        .fetch_optional(&app.db)
        .await?;
    Ok(rating.unwrap_or(1500.0).round() as i64)
}
/// Like the official server: every rated player in the pool, bucketed by 25.
pub(super) fn rating_distribution(ratings: &[f64]) -> BTreeMap<i64, i64> {
    let mut distribution = BTreeMap::<i64, i64>::new();
    for rating in ratings {
        *distribution.entry((rating / 25.0).floor() as i64 * 25).or_default() += 1;
    }
    // lazer's graph divides by the rating span, so a lone bucket (common on a small server) would
    // render NaN and throw; an empty neighbour keeps the span non-zero without changing any count.
    if distribution.len() == 1 {
        let only = *distribution.keys().next().expect("one bucket");
        distribution.insert(only + 25, 0);
    }
    distribution
}
async fn lobby_status(app: &AppState, q: &Queue) -> Result<()> {
    for (&user, &pool) in &q.lobbies {
        let players = q.waiting.get(&pool).map(Vec::as_slice).unwrap_or_default();
        let ratings: Vec<f64> =
            sqlx::query_scalar("SELECT rating FROM lazer_matchmaking_ratings WHERE pool_id = ?").bind(pool).fetch_all(&app.db).await?;
        let distribution = rating_distribution(&ratings);
        let own: Option<(f64, f64)> =
            sqlx::query_as("SELECT rating, sigma FROM lazer_matchmaking_ratings WHERE user_id = ? AND pool_id = ?")
                .bind(user)
                .bind(pool)
                .fetch_optional(&app.db)
                .await?;
        user_notify(app, user, "MatchmakingLobbyStatusChanged", 1, |w| {
            w.array(6).array(players.len());
            for id in players {
                w.int((*id).into());
            }
            w.array(distribution.len());
            for (rating, count) in &distribution {
                w.array(2).int(*rating).int(*count);
            }
            w.opt_int(own.map(|(rating, _)| rating.round() as i64)).array(0);
            if let Some((_, sigma)) = own {
                w.float(sigma);
            } else {
                w.nil();
            }
            w.nil();
        });
    }
    Ok(())
}
fn remove_queue(app: &AppState, q: &mut Queue, user: i32) {
    for players in q.waiting.values_mut() {
        players.retain(|&id| id != user);
    }
    user_notify(app, user, "MatchmakingQueueLeft", 0, |_| {});
}
pub async fn disconnected(app: &AppState, user: i32) {
    let mut queue = app.lazer.multiplayer.matchmaking.lock().await;
    remove_queue(app, &mut queue, user);
    queue.lobbies.remove(&user);
    queue.invitations.remove(&user);
    let _ = lobby_status(app, &queue).await;
}

async fn populate_pool(app: &AppState, pool: &Pool) -> Result<Vec<Item>> {
    let sets =
        app.beatmaps.search(&format!("stars>={} stars<{}", pool.stars, pool.stars + 1.0), Some(1), Some(pool.ruleset), 0, 50).await?;
    let mut items = Vec::new();
    for set in sets {
        let maps = set["beatmaps"].as_array().map(Vec::as_slice).unwrap_or_default();
        for map in maps {
            let id = map["id"].as_i64().unwrap_or_default();
            let stars = map["difficulty_rating"].as_f64().unwrap_or_default();
            // Mirrors can return a set more than once; a duplicate would deal the same card twice.
            if stars < pool.stars || stars >= pool.stars + 1.0 || items.iter().any(|i: &Item| i.map == id) {
                continue;
            }
            if let Some(map) = app.beatmaps.by_id(id).await? {
                if map.status != 1 || map.mode != pool.ruleset {
                    continue;
                }
                if pool.ruleset == 3 && map.cs.round() as i64 != pool.variant {
                    continue;
                }
                items.push(Item {
                    id: 0,
                    owner: 0,
                    map: map.id,
                    checksum: map.md5,
                    ruleset: pool.ruleset,
                    required: json!([]),
                    allowed: json!([]),
                    expired: false,
                    order: 0,
                    played: None,
                    stars: map.stars,
                    freestyle: false,
                });
                if items.len() >= app.config.matchmaking.pool_maps.max(10) {
                    return Ok(items);
                }
            }
        }
    }
    ensure!(!items.is_empty(), "The beatmap mirror has no ranked maps for this pool");
    Ok(items)
}

async fn form_match(app: &AppState, q: &mut Queue, pool: &Pool, users: &[i32], rated: bool) -> Result<()> {
    let maps = q.pools.get(&pool.id).ok_or_else(|| anyhow::anyhow!("Pool is not loaded"))?;
    let settings = Settings {
        name: format!("Shrine {}", if pool.kind == 1 { "Ranked Play" } else { "Quick Play" }),
        item: 0,
        password: uuid::Uuid::new_v4().to_string(),
        kind: if pool.kind == 1 { 4 } else { 3 },
        queue: 0,
        auto_start: 0,
        auto_skip: true,
        max: Some(users.len() as i64),
    };
    let mut room = Room::new(settings, maps.clone(), users[0], "realtime".into());
    let mut players = BTreeMap::new();
    for &user in users {
        players.insert(user, RankedUser::new(rating(app, user, pool.id).await?));
    }
    room.matchmaking = Some(Matchmaking {
        pool: pool.id,
        rated,
        stage: 0,
        round: 0,
        players,
        cards: BTreeMap::new(),
        drawn: BTreeSet::new(),
        active: users[0],
        winner: None,
        selections: BTreeMap::new(),
        discarded: BTreeSet::new(),
        accepted: BTreeSet::new(),
    });
    let mut room = create(app, room).await?;
    if pool.kind == 1 {
        let m = room.matchmaking.as_mut().expect("matchmaking");
        for item in &room.playlist {
            m.cards.insert(uuid::Uuid::new_v4().to_string(), item.clone());
        }
        // A small mirror pool is a reusable deck; cards remain distinct identities.
        while m.cards.len() < 50 {
            let item = room.playlist[m.cards.len() % room.playlist.len()].clone();
            m.cards.insert(uuid::Uuid::new_v4().to_string(), item);
        }
    }
    let room_id = room.id;
    app.lazer.multiplayer.rooms.lock().await.insert(room_id, room);
    for &user in users {
        q.invitations.insert(user, room_id);
        queue_status(app, user, 1);
        user_notify(app, user, "MatchmakingRoomInvitedWithParams", 1, |w| {
            w.array(1).int(pool.kind);
        });
    }
    let app = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        let mut queue = app.lazer.multiplayer.matchmaking.lock().await;
        let mut rooms = app.lazer.multiplayer.rooms.lock().await;
        if let Some(room) = rooms.get_mut(&room_id)
            && room.matchmaking.as_ref().is_some_and(|m| m.stage == 0)
        {
            room.state = 3;
            room.ends = Some(crate::online::now());
            let users: Vec<_> = room.matchmaking.as_ref().expect("matchmaking").players.keys().copied().collect();
            for user in users {
                queue.invitations.remove(&user);
                user_notify(&app, user, "MatchmakingQueueLeft", 0, |_| {});
                user_notify(&app, user, "DisconnectRequested", 0, |_| {});
            }
            if let Err(error) = persist(&app, room).await {
                tracing::error!(%error, "expiring matchmaking invitation");
            }
        }
    });
    Ok(())
}

pub async fn handle(app: &AppState, conn: &Arc<Conn>, inv: &mut Invocation<'_>) -> Result<bool> {
    if !matches!(
        inv.target,
        "GetMatchmakingPoolsOfType"
            | "MatchmakingJoinLobbyWithParams"
            | "MatchmakingLeaveLobby"
            | "MatchmakingJoinQueue"
            | "MatchmakingLeaveQueue"
            | "MatchmakingAcceptInvitation"
            | "MatchmakingDeclineInvitation"
            | "MatchmakingIssueDuel"
            | "MatchmakingAcceptDuel"
    ) {
        return Ok(false);
    }
    let uid = conn.user_id;
    if inv.target == "GetMatchmakingPoolsOfType" {
        let kind = inv.args.int()?;
        let pools: Vec<_> = pools(app).into_iter().filter(|p| p.kind == kind).collect();
        conn.complete_result(inv.id, |w| {
            w.array(pools.len());
            for p in &pools {
                p.write(w);
            }
        });
        return Ok(true);
    }
    let mut q = app.lazer.multiplayer.matchmaking.lock().await;
    match inv.target {
        "MatchmakingJoinLobbyWithParams" => {
            inv.args.array_len()?;
            let id = inv.args.int()?;
            pool(app, id)?;
            q.lobbies.insert(uid, id);
            conn.complete_result(inv.id, |w| {
                w.array(0);
            });
        }
        "MatchmakingLeaveLobby" => {
            remove_queue(app, &mut q, uid);
            q.lobbies.remove(&uid);
            conn.complete_void(inv.id);
        }
        "MatchmakingLeaveQueue" | "MatchmakingDeclineInvitation" => {
            remove_queue(app, &mut q, uid);
            if let Some(room_id) = q.invitations.remove(&uid) {
                let mut rooms = app.lazer.multiplayer.rooms.lock().await;
                if let Some(room) = rooms.get_mut(&room_id) {
                    room.state = 3;
                    let users: Vec<_> = room.matchmaking.as_ref().expect("matchmaking").players.keys().copied().collect();
                    for user in users {
                        q.invitations.remove(&user);
                        user_notify(app, user, "MatchmakingQueueLeft", 0, |_| {});
                    }
                    persist(app, room).await?;
                }
            }
            conn.complete_void(inv.id);
        }
        "MatchmakingJoinQueue" => {
            let id = inv.args.int()?;
            let pool = pool(app, id)?;
            ensure!(q.lobbies.get(&uid) == Some(&id), "Join the matchmaking lobby first");
            ensure!(!q.invitations.contains_key(&uid), "An invitation is already pending");
            if let std::collections::btree_map::Entry::Vacant(entry) = q.pools.entry(id) {
                entry.insert(populate_pool(app, &pool).await?);
            }
            remove_queue(app, &mut q, uid);
            q.waiting.entry(id).or_default().push(uid);
            user_notify(app, uid, "MatchmakingQueueJoined", 0, |_| {});
            queue_status(app, uid, 0);
            let needed = if pool.kind == 1 { 2 } else { app.config.matchmaking.quick_play_players.clamp(1, 16) };
            if q.waiting[&id].len() >= needed {
                let users: Vec<_> = q.waiting.get_mut(&id).expect("queue").drain(..needed).collect();
                form_match(app, &mut q, &pool, &users, true).await?;
            }
            conn.complete_void(inv.id);
        }
        "MatchmakingAcceptInvitation" => {
            let room_id = *q.invitations.get(&uid).ok_or_else(|| anyhow::anyhow!("No pending invitation"))?;
            let mut rooms = app.lazer.multiplayer.rooms.lock().await;
            let room = rooms.get_mut(&room_id).ok_or_else(|| anyhow::anyhow!("Match expired"))?;
            let m = room.matchmaking.as_mut().expect("matchmaking");
            m.accepted.insert(uid);
            queue_status(app, uid, 2);
            if m.accepted.len() == m.players.len() {
                let ids: Vec<_> = m.players.keys().copied().collect();
                for user in ids {
                    q.invitations.remove(&user);
                    user_notify(app, user, "MatchmakingRoomReady", 2, |w| {
                        w.int(room_id).str(&room.settings.password);
                    });
                }
            }
            persist(app, room).await?;
            conn.complete_void(inv.id);
        }
        "MatchmakingIssueDuel" => {
            inv.args.array_len()?;
            let opponent = inv.args.int()? as i32;
            let pool_id = inv.args.int()?;
            let pool = pool(app, pool_id)?;
            ensure!(
                opponent != uid && !app.lazer.hubs.conns_for_user(super::super::Hub::Multiplayer, opponent).is_empty(),
                "Opponent is unavailable"
            );
            if let std::collections::btree_map::Entry::Vacant(entry) = q.pools.entry(pool_id) {
                entry.insert(populate_pool(app, &pool).await?);
            }
            let id = uuid::Uuid::new_v4().to_string();
            q.duels.insert(id.clone(), (uid, opponent, pool_id));
            user_notify(app, opponent, "MatchmakingDuelIssued", 1, |w| {
                w.array(3).str(&id).int(uid.into());
                pool.write(w);
            });
            conn.complete_result(inv.id, |w| {
                w.array(0);
            });
        }
        "MatchmakingAcceptDuel" => {
            inv.args.array_len()?;
            let id = inv.args.str()?;
            let &(challenger, opponent, pool_id) = q.duels.get(id).ok_or_else(|| anyhow::anyhow!("Duel expired"))?;
            ensure!(uid == opponent, "Duel is not addressed to you");
            q.duels.remove(id);
            form_match(app, &mut q, &pool(app, pool_id)?, &[challenger, opponent], false).await?;
            conn.complete_result(inv.id, |w| {
                w.array(0);
            });
        }
        _ => unreachable!(),
    }
    lobby_status(app, &q).await?;
    Ok(true)
}

fn draw(app: &AppState, room: &mut Room, uid: i32, count: usize) {
    let m = room.matchmaking.as_mut().expect("matchmaking");
    let cards: Vec<_> = m.cards.keys().filter(|c| !m.drawn.contains(*c)).take(count).cloned().collect();
    for card in cards {
        m.drawn.insert(card.clone());
        m.players.get_mut(&uid).expect("player").hand.push(card.clone());
        let item = &m.cards[&card];
        for &user in m.players.keys() {
            user_notify(app, user, "RankedPlayCardAdded", 2, |w| {
                w.int(uid.into()).array(1).str(&card);
            });
        }
        user_notify(app, uid, "RankedPlayCardRevealed", 2, |w| {
            w.array(1).str(&card);
            item.write(w);
        });
    }
}
fn stage(app: &AppState, room: &mut Room, next: i64, seconds: u64) {
    room.matchmaking.as_mut().expect("matchmaking").stage = next;
    match_changed(app, room);
    countdown(app, room, if room.settings.kind == 4 { 4 } else { 3 }, seconds, Some(next));
}
pub fn joined(app: &AppState, room: &mut Room) -> Result<()> {
    if room.matchmaking.is_none() {
        return Ok(());
    }
    let m = room.matchmaking.as_ref().expect("matchmaking");
    if m.stage != 0 {
        return Ok(());
    }
    if room.settings.kind == 4 {
        let empty: Vec<_> = room.users.iter().filter(|u| m.players[&u.id].hand.is_empty()).map(|u| u.id).collect();
        for user in empty {
            draw(app, room, user, 5);
        }
    }
    if room.users.len() == room.matchmaking.as_ref().expect("matchmaking").players.len() {
        advance(app, room)?;
    }
    Ok(())
}

pub fn advance(app: &AppState, room: &mut Room) -> Result<()> {
    let m = room.matchmaking.as_ref().ok_or_else(|| anyhow::anyhow!("Not a matchmaking room"))?;
    let old = m.stage;
    let ranked = room.settings.kind == 4;
    let duration = app.config.matchmaking.stage_seconds.max(1);
    if ranked {
        match old {
            0 | 8 => {
                if m.players.values().filter(|p| p.life > 0).count() < 2
                    || (m.drawn.len() == m.cards.len() && m.players.values().all(|p| p.hand.is_empty()))
                {
                    stage(app, room, 9, 3600);
                    return Ok(());
                }
                let m = room.matchmaking.as_mut().expect("matchmaking");
                m.round += 1;
                for user in m.players.values_mut() {
                    user.damage = None;
                }
                let ids: Vec<_> = m.players.keys().copied().collect();
                m.active = ids[(m.round as usize - 1) % ids.len()];
                let active = m.active;
                let round = m.round;
                let users: Vec<_> = room.users.iter().map(|u| u.id).collect();
                for user in users {
                    user_state(app, room, user, 0);
                }
                if round >= 3 {
                    draw(app, room, active, 1);
                }
                stage(app, room, 1, duration);
            }
            1 => stage(app, room, if m.round == 1 { 2 } else { 4 }, duration),
            2 => stage(app, room, 3, 3),
            3 => stage(app, room, 4, duration),
            4 => {
                let uid = m.active;
                let card = m.players[&uid].hand.first().cloned().ok_or_else(|| anyhow::anyhow!("Empty card hand"))?;
                activate(app, room, uid, &card)?;
            }
            5 => {
                if !room.users.iter().all(|u| u.availability == 4) {
                    skip_unready(app, room);
                    return Ok(());
                }
                stage(app, room, 6, duration);
            }
            6 => {
                if !room.users.iter().all(|u| u.state == 1 && u.availability == 4) {
                    skip_unready(app, room);
                    return Ok(());
                }
                stop_countdowns(app, room);
                room.matchmaking.as_mut().expect("matchmaking").stage = 7;
                match_changed(app, room);
                start(app, room)?;
            }
            9 => {
                stop_countdowns(app, room);
                super::state(app, room, 3);
                room.ends = Some(crate::online::now());
            }
            _ => bail!("Cannot advance during gameplay"),
        }
    } else {
        match old {
            0 | 7 => {
                if m.round as usize >= app.config.matchmaking.quick_play_rounds {
                    stage(app, room, 8, 3600);
                    return Ok(());
                }
                let m = room.matchmaking.as_mut().expect("matchmaking");
                m.round += 1;
                m.selections.clear();
                let round = m.round;
                room.settings.item = room.playlist[(round as usize - 1) % room.playlist.len()].id;
                let users: Vec<_> = room.users.iter().map(|u| u.id).collect();
                for user in users {
                    user_state(app, room, user, 0);
                }
                settings_changed(app, room);
                stage(app, room, 1, duration);
            }
            1 => stage(app, room, 2, duration),
            2 => {
                if let Some(&item) = m.selections.values().next() {
                    room.settings.item = item;
                }
                settings_changed(app, room);
                stage(app, room, 3, 3);
            }
            3 => stage(app, room, 4, 120),
            4 => {
                let ready = room.users.iter().filter(|u| u.state == 1 && u.availability == 4).count();
                if ready >= 2 || (room.users.len() == 1 && ready == 1) {
                    stage(app, room, 5, duration);
                } else {
                    stage(app, room, 4, 120);
                }
            }
            5 => {
                ensure!(room.users.iter().any(|u| u.state == 1), "Players are not ready");
                stop_countdowns(app, room);
                room.matchmaking.as_mut().expect("matchmaking").stage = 6;
                match_changed(app, room);
                start(app, room)?;
            }
            8 => {
                stop_countdowns(app, room);
                super::state(app, room, 3);
                room.ends = Some(crate::online::now());
            }
            _ => bail!("Cannot advance during gameplay"),
        }
    }
    Ok(())
}
fn skip_unready(app: &AppState, room: &mut Room) {
    let m = room.matchmaking.as_mut().expect("matchmaking");
    let any_ready = room.users.iter().any(|u| u.availability == 4 && u.state == 1);
    if any_ready {
        for user in &room.users {
            if (user.availability != 4 || user.state != 1)
                && let Some(player) = m.players.get_mut(&user.id)
            {
                player.life = (player.life - 100_000).max(0);
            }
        }
    }
    let _ = round_finished(app, room);
}

fn activate(app: &AppState, room: &mut Room, uid: i32, card: &str) -> Result<()> {
    let m = room.matchmaking.as_mut().expect("matchmaking");
    ensure!(m.stage == 4 && m.active == uid && m.players[&uid].hand.iter().any(|c| c == card), "Card cannot be played now");
    let mut item = m.cards[card].clone();
    item.id = room.next_item;
    room.next_item += 1;
    item.owner = uid;
    item.expired = false;
    room.settings.item = item.id;
    let card_string = card.to_owned();
    notify(app, room, "RankedPlayCardRevealed", 2, |w| {
        w.array(1).str(&card_string);
        item.write(w);
    });
    notify(app, room, "PlaylistItemAdded", 1, |w| item.write(w));
    room.playlist.push(item);
    super::reset_map(app, room);
    settings_changed(app, room);
    notify(app, room, "RankedPlayCardPlayed", 1, |w| {
        w.array(1).str(card);
    });
    room.matchmaking.as_mut().expect("matchmaking").players.get_mut(&uid).expect("player").hand.retain(|c| c != card);
    notify(app, room, "RankedPlayCardRemoved", 2, |w| {
        w.int(uid.into()).array(1).str(card);
    });
    stage(app, room, 5, 120);
    Ok(())
}
pub fn availability_changed(app: &AppState, room: &mut Room) -> Result<()> {
    if let Some(m) = &room.matchmaking
        && ((room.settings.kind == 4 && m.stage == 5)
            || (room.settings.kind == 3 && m.stage == 4 && room.users.iter().all(|u| u.state == 1)))
        && room.users.iter().all(|u| u.availability == 4)
    {
        advance(app, room)?;
    }
    if let Some(m) = &room.matchmaking
        && ((room.settings.kind == 4 && m.stage == 6) || (room.settings.kind == 3 && m.stage == 5))
        && room.users.iter().all(|u| u.availability == 4 && u.state == 1)
    {
        advance(app, room)?;
    }
    Ok(())
}
pub fn room_request(app: &AppState, room: &mut Room, uid: i32, target: &str, r: &mut super::super::msgpack::Reader<'_>) -> Result<()> {
    let m = room.matchmaking.as_mut().ok_or_else(|| anyhow::anyhow!("Not a matchmaking room"))?;
    match target {
        "MatchmakingSkipToNextStage" => advance(app, room)?,
        "MatchmakingToggleSelection" => {
            ensure!(room.settings.kind == 3 && m.stage == 2, "Not selecting maps");
            let item = r.int()?;
            ensure!(room.playlist.iter().any(|i| i.id == item), "Invalid selection");
            if m.selections.remove(&uid) == Some(item) {
                notify(app, room, "MatchmakingItemDeselected", 2, |w| {
                    w.int(uid.into()).int(item);
                });
            } else {
                m.selections.insert(uid, item);
                notify(app, room, "MatchmakingItemSelected", 2, |w| {
                    w.int(uid.into()).int(item);
                });
            }
        }
        "DiscardCards" => {
            ensure!(room.settings.kind == 4 && m.stage == 2 && !m.discarded.contains(&uid), "Cannot discard now");
            let count = r.array_len()?;
            let mut cards = BTreeSet::new();
            for _ in 0..count {
                r.array_len()?;
                cards.insert(r.str()?.to_owned());
            }
            ensure!(cards.iter().all(|c| m.players[&uid].hand.contains(c)), "Card is not in hand");
            m.players.get_mut(&uid).expect("player").hand.retain(|c| !cards.contains(c));
            m.discarded.insert(uid);
            for card in &cards {
                notify(app, room, "RankedPlayCardRemoved", 2, |w| {
                    w.int(uid.into()).array(1).str(card);
                });
            }
            draw(app, room, uid, cards.len());
            if room.matchmaking.as_ref().expect("matchmaking").discarded.len() == room.users.len() {
                advance(app, room)?;
            }
        }
        "PlayCard" => {
            r.array_len()?;
            let card = r.str()?;
            activate(app, room, uid, card)?;
        }
        _ => unreachable!(),
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct RoundResult {
    user_id: i32,
    score: i64,
    accuracy: f64,
    max_combo: i64,
    statistics_json: Option<String>,
}

pub fn round_finished(app: &AppState, room: &mut Room) -> Result<()> {
    let item = room.settings.item;
    let room_id = room.id;
    let app = app.clone();
    tokio::spawn(async move {
        let scores: Result<Vec<RoundResult>, _> = sqlx::query_as("SELECT s.user_id, MAX(s.score) AS score, s.accuracy, s.max_combo, s.statistics_json FROM scores s JOIN lazer_room_scores r ON r.score_id = s.id WHERE r.room_id = ? AND r.item_id = ? GROUP BY s.user_id ORDER BY MAX(s.score) DESC").bind(room_id).bind(item).fetch_all(&app.db).await;
        let Ok(scores) = scores else { return };
        let mut rooms = app.lazer.multiplayer.rooms.lock().await;
        let Some(room) = rooms.get_mut(&room_id) else { return };
        let ranked = room.settings.kind == 4;
        let m = room.matchmaking.as_mut().expect("matchmaking");
        for (place, result) in scores.iter().enumerate() {
            if let Some(user) = m.players.get_mut(&result.user_id) {
                let stats: BTreeMap<String, i64> =
                    result.statistics_json.as_deref().and_then(|v| serde_json::from_str(v).ok()).unwrap_or_default();
                let statistics = stats
                    .into_iter()
                    .filter_map(|(key, count)| {
                        let key = match key.as_str() {
                            "miss" => 1,
                            "meh" => 2,
                            "ok" => 3,
                            "good" => 4,
                            "great" => 5,
                            "perfect" => 6,
                            "small_tick_miss" => 7,
                            "small_tick_hit" => 8,
                            "large_tick_miss" => 9,
                            "large_tick_hit" => 10,
                            "small_bonus" => 11,
                            "large_bonus" => 12,
                            "ignore_miss" => 13,
                            "ignore_hit" => 14,
                            "combo_break" => 15,
                            "slider_tail_hit" => 16,
                            "legacy_combo_increase" => 99,
                            _ => return None,
                        };
                        Some((key, count))
                    })
                    .collect();
                user.rounds.insert(
                    m.round,
                    super::model::RoundScore {
                        placement: place as i64 + 1,
                        score: result.score,
                        accuracy: result.accuracy,
                        combo: result.max_combo,
                        statistics,
                    },
                );
            }
        }
        // Players without a submitted score count as 0, and only a unique top score wins (official ResultsStage).
        let score_of = |uid: i32| scores.iter().find(|s| s.user_id == uid).map_or(0, |s| s.score);
        for user in m.players.values_mut() {
            user.take_damage(0, 1.0, 0);
        }
        let best = m.players.keys().map(|&uid| score_of(uid)).max().unwrap_or_default();
        let top: Vec<i32> = m.players.keys().copied().filter(|&uid| score_of(uid) == best).collect();
        if let [winner] = top[..] {
            let personal_multiplier = 0.5 * (m.players[&winner].wins + 1) as f64;
            let multiplier = 0.5 * m.round as f64 + personal_multiplier;
            for (&uid, user) in &mut m.players {
                if uid != winner {
                    user.take_damage(best - score_of(uid), multiplier, 50_000);
                }
            }
            m.players.get_mut(&winner).expect("winner").wins += 1;
        }
        let ended = if ranked {
            m.players.values().filter(|p| p.life > 0).count() < 2
                || (m.drawn.len() == m.cards.len() && m.players.values().all(|p| p.hand.is_empty()))
        } else {
            m.round as usize >= app.config.matchmaking.quick_play_rounds
        };
        if ended {
            m.winner = m.players.iter().max_by_key(|(_, p)| if ranked { p.life } else { p.wins }).map(|(&id, _)| id);
        }
        if ended && m.rated {
            let count = m.players.len();
            let ratings: Vec<_> = m.players.iter().map(|(&id, p)| (id, p.rating, p.life, p.wins)).collect();
            for (uid, before, life, wins) in &ratings {
                let mut delta = 0.0;
                for (other, rating, other_life, other_wins) in &ratings {
                    if other == uid {
                        continue;
                    }
                    let mine = if ranked { life } else { wins };
                    let theirs = if ranked { other_life } else { other_wins };
                    let actual = if mine > theirs {
                        1.0
                    } else if mine == theirs {
                        0.5
                    } else {
                        0.0
                    };
                    delta += 32.0 * (actual - 1.0 / (1.0 + 10_f64.powf((*rating - *before) as f64 / 400.0)));
                }
                let after = (*before as f64 + delta / (count - 1).max(1) as f64).max(600.0).round() as i64;
                m.players.get_mut(uid).expect("player").after = after;
                if let Err(error) = sqlx::query("INSERT INTO lazer_matchmaking_ratings (user_id, pool_id, rating, contests) VALUES (?, ?, ?, 1) ON CONFLICT(user_id, pool_id) DO UPDATE SET rating = excluded.rating, contests = contests + 1").bind(uid).bind(m.pool).bind(after).execute(&app.db).await { tracing::error!(%error, "saving matchmaking rating"); }
            }
        }
        if let Some(item) = room.playlist.iter_mut().find(|i| i.id == item) {
            item.expired = true;
            item.played = Some(crate::online::now());
            let item = item.clone();
            notify(&app, room, "PlaylistItemChanged", 1, |w| item.write(w));
        }
        stage(&app, room, if ranked { 8 } else { 7 }, app.config.matchmaking.stage_seconds.max(1));
        if let Err(error) = persist(&app, room).await {
            tracing::error!(%error, "saving matchmaking result");
        }
    });
    Ok(())
}
