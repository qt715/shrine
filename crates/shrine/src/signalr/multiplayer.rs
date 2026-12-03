//! Authoritative lazer rooms, gameplay and matchmaking.

mod matchmaking;
pub mod model;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Result, bail, ensure};
use tokio::sync::Mutex;

use super::msgpack::Writer;
use super::{Conn, Hub, Invocation};
use crate::state::AppState;
use model::{Countdown, Item, Room, Settings, User};

#[derive(Default)]
pub struct MultiplayerState {
    pub rooms: Mutex<BTreeMap<i64, Room>>,
    pub matchmaking: Mutex<matchmaking::Queue>,
}

pub fn notify(app: &AppState, room: &Room, target: &str, argc: usize, args: impl Fn(&mut Writer)) {
    for user in &room.users {
        user_notify(app, user.id, target, argc, &args);
    }
}

pub fn user_notify(app: &AppState, user: i32, target: &str, argc: usize, args: impl Fn(&mut Writer)) {
    for conn in app.lazer.hubs.conns_for_user(Hub::Multiplayer, user) {
        conn.invoke(target, argc, &args);
    }
}

pub async fn persist(app: &AppState, room: &Room) -> Result<()> {
    let ids = serde_json::to_string(&room.everyone())?;
    let mut tx = app.db.begin().await?;
    sqlx::query("UPDATE lazer_rooms SET data = ? WHERE id = ?").bind(serde_json::to_string(room)?).bind(room.id).execute(&mut *tx).await?;
    sqlx::query("INSERT OR IGNORE INTO lazer_room_participants (user_id, room_id) SELECT value, ? FROM json_each(?)")
        .bind(room.id)
        .bind(ids)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Realtime rooms live in hub memory, so after a restart nobody is connected to
/// them any more. Ends them instead of listing them as joinable with ghost users.
pub async fn close_orphaned_rooms(app: &AppState) -> Result<()> {
    let rows: Vec<(i64, String)> = sqlx::query_as("SELECT id, data FROM lazer_rooms").fetch_all(&app.db).await?;
    let now = crate::online::now();
    for (id, data) in rows {
        let Ok(mut room) = serde_json::from_str::<Room>(&data) else { continue };
        if room.category != "realtime" || room.state == 3 {
            continue;
        }
        room.users.clear();
        room.countdowns.clear();
        room.state = 3;
        room.ends = Some(now);
        persist(app, &room).await?;
        tracing::info!(room = id, "ended realtime room left over from the previous run");
    }
    Ok(())
}

pub async fn validate_item(app: &AppState, item: &mut Item) -> Result<()> {
    ensure!((0..=3).contains(&item.ruleset), "Unsupported ruleset");
    ensure!(!item.freestyle || item.allowed.as_array().is_none_or(Vec::is_empty), "Freestyle cannot have allowed mods");
    let map = app.beatmaps.by_id(item.map).await?.ok_or_else(|| anyhow::anyhow!("Beatmap does not exist online"))?;
    ensure!(map.mode == 0 || map.mode == item.ruleset, "Invalid beatmap and ruleset combination");
    ensure!(item.checksum.is_empty() || item.checksum.eq_ignore_ascii_case(&map.md5), "Beatmap checksum mismatch");
    item.checksum = map.md5;
    item.stars = map.stars;
    Ok(())
}

pub async fn create(app: &AppState, mut room: Room) -> Result<Room> {
    room.settings.validate(0)?;
    ensure!(room.settings.kind <= 2 || room.matchmaking.is_some(), "Matchmaking rooms are created by the queue");
    ensure!(!room.playlist.is_empty(), "Room requires a playlist");
    for item in &mut room.playlist {
        validate_item(app, item).await?;
        item.id = room.next_item;
        room.next_item += 1;
        item.owner = room.host;
        item.expired = false;
        item.played = None;
    }
    room.reorder();
    room.id = sqlx::query("INSERT INTO lazer_rooms (data) VALUES ('{}')").execute(&app.db).await?.last_insert_rowid();
    let channel = app.online.create_channel(&format!("#lazer_mp_{}", room.id), &room.settings.name, false, true);
    room.channel = channel.lock().id;
    persist(app, &room).await?;
    Ok(room)
}

fn host(room: &Room, user: i32) -> Result<()> {
    ensure!(room.host == user && room.matchmaking.is_none(), "Only the room host can perform this action");
    Ok(())
}

fn state(app: &AppState, room: &mut Room, value: i64) {
    room.state = value;
    notify(app, room, "RoomStateChanged", 1, |w| {
        w.int(value);
    });
}

fn user_state(app: &AppState, room: &mut Room, id: i32, value: i64) {
    if let Some(user) = room.users.iter_mut().find(|u| u.id == id) {
        user.state = value;
    }
    notify(app, room, "UserStateChanged", 2, |w| {
        w.int(id.into()).int(value);
    });
}

fn settings_changed(app: &AppState, room: &Room) {
    notify(app, room, "SettingsChanged", 1, |w| room.settings.write(w));
}

fn match_changed(app: &AppState, room: &Room) {
    notify(app, room, "MatchRoomStateChanged", 1, |w| room.write_match(w));
}

fn assign_slots(room: &mut Room) {
    room.slots = room.settings.max.map(|max| {
        let mut slots = vec![None; max as usize];
        for (slot, user) in slots.iter_mut().zip(&room.users) {
            *slot = Some(user.id.into());
        }
        slots
    });
}

pub fn join(app: &AppState, room: &mut Room, user: i32, password: &str) -> Result<()> {
    ensure!(room.state != 3 && room.ends.is_none_or(|end| end > crate::online::now()), "Room has ended");
    ensure!(room.settings.password == password, "Incorrect room password");
    if room.users.iter().any(|u| u.id == user) {
        return Ok(());
    }
    ensure!(room.settings.max.is_none_or(|max| (room.users.len() as i64) < max), "Room is full");
    ensure!(room.matchmaking.as_ref().is_none_or(|m| m.players.contains_key(&user)), "Not invited to this match");
    let mut member = User::new(user);
    if room.settings.kind == 2 {
        let red = room.users.iter().filter(|u| u.team == Some(0)).count();
        let blue = room.users.iter().filter(|u| u.team == Some(1)).count();
        member.team = Some(i64::from(red > blue));
    }
    notify(app, room, "UserJoined", 1, |w| member.write(w));
    room.users.push(member);
    room.participants.insert(user);
    assign_slots(room);
    match_changed(app, room);
    Ok(())
}

pub fn leave(app: &AppState, room: &mut Room, user: i32, kicked: bool) {
    let Some(index) = room.users.iter().position(|u| u.id == user) else { return };
    let member = room.users[index].clone();
    notify(app, room, if kicked { "UserKicked" } else { "UserLeft" }, 1, |w| member.write(w));
    room.users.remove(index);
    if let Some(m) = room.matchmaking.as_mut()
        && let Some(player) = m.players.get_mut(&user)
    {
        player.life = 0;
        if m.stage == 0 {
            stop_countdowns(app, room);
            state(app, room, 3);
        } else if room.state == 0 {
            let _ = matchmaking::round_finished(app, room);
        }
    }
    if room.host == user
        && let Some(new_host) = room.users.first()
    {
        room.host = new_host.id;
        notify(app, room, "HostChanged", 1, |w| {
            w.int(room.host.into());
        });
    }
    assign_slots(room);
    match_changed(app, room);
    if room.users.is_empty() && room.category == "realtime" {
        state(app, room, 3);
        room.ends = Some(crate::online::now());
        room.countdowns.clear();
    } else {
        update_gameplay(app, room);
        results_ready(app, room);
    }
}

pub async fn disconnected(app: &AppState, conn: &Arc<Conn>) {
    if !app.lazer.hubs.conns_for_user(Hub::Multiplayer, conn.user_id).is_empty() {
        return;
    }
    let mut rooms = app.lazer.multiplayer.rooms.lock().await;
    for room in rooms.values_mut().filter(|r| r.users.iter().any(|u| u.id == conn.user_id)) {
        leave(app, room, conn.user_id, false);
        if let Err(error) = persist(app, room).await {
            tracing::error!(%error, "persisting disconnected room");
        }
    }
    drop(rooms);
    matchmaking::disconnected(app, conn.user_id).await;
}

fn stop_countdowns(app: &AppState, room: &mut Room) {
    for countdown in std::mem::take(&mut room.countdowns) {
        notify(app, room, "MatchEvent", 1, |w| {
            w.union(1).array(1).int(countdown.id);
        });
    }
}

pub fn countdown(app: &AppState, room: &mut Room, tag: i64, seconds: u64, stage: Option<i64>) {
    stop_countdowns(app, room);
    let id = room.next_countdown;
    room.next_countdown += 1;
    let cd = Countdown { id, tag, deadline: crate::online::now() + seconds as i64, stage };
    notify(app, room, "MatchEvent", 1, |w| {
        w.union(0).array(1);
        cd.write(w);
    });
    room.countdowns.push(cd);
    let app = app.clone();
    let room_id = room.id;
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
        let mut rooms = app.lazer.multiplayer.rooms.lock().await;
        if let Some(room) = rooms.get_mut(&room_id)
            && room.countdowns.iter().any(|c| c.id == id)
        {
            stop_countdowns(&app, room);
            let result = match tag {
                0 => start(&app, room),
                1 => {
                    force_start(&app, room);
                    Ok(())
                }
                _ => matchmaking::advance(&app, room),
            };
            if let Err(error) = result {
                tracing::warn!(%error, room_id, "multiplayer countdown");
            }
            if let Err(error) = persist(&app, room).await {
                tracing::error!(%error, "persisting countdown");
            }
        }
    });
}

pub fn start(app: &AppState, room: &mut Room) -> Result<()> {
    ensure!(room.state == 0, "Match already started");
    ensure!(room.playlist.iter().any(|i| i.id == room.settings.item && !i.expired), "No unplayed item selected");
    let ready: Vec<_> = room.users.iter().filter(|u| u.state == 1).map(|u| u.id).collect();
    if ready.is_empty() {
        advance_playlist(app, room);
        return Ok(());
    }
    room.results_item = Some(room.settings.item);
    for user in &mut room.users {
        user.voted = false;
    }
    for user in ready {
        user_state(app, room, user, 2);
    }
    state(app, room, 1);
    notify(app, room, "LoadRequested", 0, |_| {});
    countdown(app, room, 1, 60, None);
    Ok(())
}

fn force_start(app: &AppState, room: &mut Room) {
    if room.state != 1 {
        return;
    }
    stop_countdowns(app, room);
    let users: Vec<_> = room.users.iter().filter(|u| (2..=4).contains(&u.state)).map(|u| (u.id, u.state)).collect();
    let mut playing = false;
    for (id, old) in users {
        if old >= 3 {
            user_state(app, room, id, 5);
            user_notify(app, id, "GameplayStarted", 0, |_| {});
            playing = true;
        } else {
            user_state(app, room, id, 0);
            user_notify(app, id, "GameplayAborted", 1, |w| {
                w.int(0);
            });
        }
    }
    state(app, room, if playing { 2 } else { 0 });
}

pub fn update_gameplay(app: &AppState, room: &mut Room) {
    if room.state == 1 && room.users.iter().filter(|u| (2..=6).contains(&u.state)).all(|u| u.state == 4) {
        force_start(app, room);
    }
    if room.state == 2 && room.users.iter().all(|u| u.state != 5) {
        let finished: Vec<_> = room.users.iter().filter(|u| u.state == 6).map(|u| u.id).collect();
        // No ResultsReady when everyone aborted (official server behaviour).
        if finished.is_empty() {
            room.results_item = None;
        }
        for user in finished {
            user_state(app, room, user, 7);
        }
        state(app, room, 0);
        if room.matchmaking.is_none() {
            advance_playlist(app, room);
        }
        results_ready(app, room);
    }
}

pub fn reset_map(app: &AppState, room: &mut Room) {
    for user in &mut room.users {
        user.availability = 0;
        user.progress = None;
        user.map = None;
        user.ruleset = None;
    }
    for user in &room.users {
        notify(app, room, "UserBeatmapAvailabilityChanged", 2, |w| {
            w.int(user.id.into()).array(2).int(0).nil();
        });
        notify(app, room, "UserStyleChanged", 3, |w| {
            w.int(user.id.into()).nil().nil();
        });
    }
}

fn advance_playlist(app: &AppState, room: &mut Room) {
    if let Some(item) = room.playlist.iter_mut().find(|i| i.id == room.settings.item) {
        item.expired = true;
        item.played = Some(crate::online::now());
        let item = item.clone();
        notify(app, room, "PlaylistItemChanged", 1, |w| item.write(w));
        if room.settings.queue == 0 && room.playlist.iter().all(|i| i.expired) {
            let mut new = item;
            new.id = room.next_item;
            room.next_item += 1;
            new.expired = false;
            new.played = None;
            notify(app, room, "PlaylistItemAdded", 1, |w| new.write(w));
            room.playlist.push(new);
        }
    }
    room.reorder();
    reset_map(app, room);
    settings_changed(app, room);
}

/// Clients submit their score before reporting FinishedPlay, so results are
/// ready as soon as nobody is playing. Waiting for every player's submission
/// instead would hang the room whenever a client skips it (no hits, zero score).
pub fn results_ready(app: &AppState, room: &mut Room) {
    if room.state == 0 && room.results_item.is_some() {
        notify(app, room, "ResultsReady", 0, |_| {});
        room.results_item = None;
        if room.matchmaking.is_some()
            && let Err(error) = matchmaking::round_finished(app, room)
        {
            tracing::warn!(%error, "finishing matchmaking round");
        }
    }
}

pub async fn handle(app: &AppState, conn: &Arc<Conn>, inv: Invocation<'_>) -> Result<()> {
    let id = inv.id;
    if let Err(error) = handle_inner(app, conn, inv).await {
        conn.complete_error(id, &error.to_string());
    }
    Ok(())
}

async fn handle_inner(app: &AppState, conn: &Arc<Conn>, mut inv: Invocation<'_>) -> Result<()> {
    if matchmaking::handle(app, conn, &mut inv).await? {
        return Ok(());
    }
    let mut rooms = app.lazer.multiplayer.rooms.lock().await;
    match inv.target {
        "CreateRoom" => {
            ensure!(!rooms.values().any(|r| r.users.iter().any(|u| u.id == conn.user_id)), "Leave your current room first");
            let mut room = create(app, Room::read(&mut inv.args, conn.user_id)?).await?;
            let password = room.settings.password.clone();
            join(app, &mut room, conn.user_id, &password)?;
            persist(app, &room).await?;
            conn.complete_result(inv.id, |w| room.write(w));
            rooms.insert(room.id, room);
            return Ok(());
        }
        "JoinRoom" | "JoinRoomWithPassword" => {
            let room_id = inv.args.int()?;
            let password = if inv.target == "JoinRoomWithPassword" { inv.args.str()? } else { "" };
            ensure!(
                !rooms.values().any(|r| r.id != room_id && r.users.iter().any(|u| u.id == conn.user_id)),
                "Leave your current room first"
            );
            if let std::collections::btree_map::Entry::Vacant(entry) = rooms.entry(room_id) {
                let data: Option<String> =
                    sqlx::query_scalar("SELECT data FROM lazer_rooms WHERE id = ?").bind(room_id).fetch_optional(&app.db).await?;
                let mut room: Room = serde_json::from_str(&data.ok_or_else(|| anyhow::anyhow!("Room does not exist"))?)?;
                room.users.clear();
                entry.insert(room);
            }
            let room = rooms.get_mut(&room_id).expect("inserted");
            join(app, room, conn.user_id, password)?;
            conn.complete_result(inv.id, |w| room.write(w));
            matchmaking::joined(app, room)?;
            persist(app, room).await?;
            return Ok(());
        }
        _ => {}
    }
    let Some(room) = rooms.values_mut().find(|r| r.users.iter().any(|u| u.id == conn.user_id)) else {
        if inv.target == "LeaveRoom" {
            conn.complete_void(inv.id);
            return Ok(());
        }
        bail!("You are not in a multiplayer room");
    };
    let uid = conn.user_id;
    let index = room.users.iter().position(|u| u.id == uid).expect("room membership");
    match inv.target {
        "LeaveRoom" => leave(app, room, uid, false),
        "TransferHost" => {
            host(room, uid)?;
            let next = inv.args.int()? as i32;
            ensure!(room.users.iter().any(|u| u.id == next), "User is not in room");
            room.host = next;
            notify(app, room, "HostChanged", 1, |w| {
                w.int(next.into());
            });
        }
        "KickUser" => {
            host(room, uid)?;
            let kicked = inv.args.int()? as i32;
            ensure!(kicked != uid, "Cannot kick yourself");
            leave(app, room, kicked, true);
        }
        "ChangeSettings" => {
            host(room, uid)?;
            ensure!(room.state == 0, "Cannot change settings during gameplay");
            let settings = Settings::read(&mut inv.args)?;
            settings.validate(room.users.len())?;
            ensure!((1..=2).contains(&settings.kind), "Invalid realtime match type");
            ensure!(room.playlist.iter().any(|i| i.id == settings.item), "Invalid playlist item");
            room.settings = settings;
            for user in &mut room.users {
                user.team = (room.settings.kind == 2).then_some(i64::from(user.id % 2));
            }
            assign_slots(room);
            room.reorder();
            settings_changed(app, room);
            match_changed(app, room);
            for user in &room.users {
                notify(app, room, "MatchUserStateChanged", 2, |w| {
                    w.int(user.id.into());
                    user.write_team(w);
                });
            }
            unready(app, room);
        }
        "ChangeState" => {
            let new = inv.args.int()?;
            if new == 1 {
                ensure!(room.playlist.iter().any(|i| i.id == room.settings.item && !i.expired), "No unplayed item");
            }
            if room.users[index].change_state(new)? {
                notify(app, room, "UserStateChanged", 2, |w| {
                    w.int(uid.into()).int(new);
                });
                if new == 8 && room.state != 0 {
                    user_notify(app, uid, "LoadRequested", 0, |_| {});
                }
            }
            update_gameplay(app, room);
            matchmaking::availability_changed(app, room)?;
            if room.state == 0 && room.settings.auto_start > 0 && new == 1 && room.countdowns.is_empty() {
                countdown(app, room, 0, (room.settings.auto_start / 10_000_000).max(1) as u64, None);
            }
        }
        "ChangeBeatmapAvailability" => {
            ensure!(inv.args.array_len()? == 2, "Invalid beatmap availability");
            let availability = inv.args.int()?;
            let progress = inv.args.opt_float()?;
            room.users[index].availability = availability;
            room.users[index].progress = progress;
            notify(app, room, "UserBeatmapAvailabilityChanged", 2, |w| {
                w.int(uid.into()).array(2).int(availability);
                if let Some(p) = progress {
                    w.float(p);
                } else {
                    w.nil();
                }
            });
            matchmaking::availability_changed(app, room)?;
        }
        "ChangeUserMods" => {
            let mods = inv.args.api_mods()?;
            ensure!(!(2..=6).contains(&room.users[index].state), "Cannot change mods during gameplay");
            room.users[index].mods = mods.clone();
            notify(app, room, "UserModsChanged", 2, |w| {
                w.int(uid.into()).api_mods(&mods);
            });
            if room.users[index].state == 1 {
                user_state(app, room, uid, 0);
            }
        }
        "ChangeUserStyle" => {
            let map = inv.args.opt_int()?;
            let ruleset = inv.args.opt_int()?;
            ensure!(room.playlist.iter().any(|i| i.id == room.settings.item && i.freestyle), "Current item is not freestyle");
            ensure!(ruleset.is_none_or(|r| (0..=3).contains(&r)), "Invalid ruleset");
            room.users[index].map = map;
            room.users[index].ruleset = ruleset;
            notify(app, room, "UserStyleChanged", 3, |w| {
                w.int(uid.into()).opt_int(map).opt_int(ruleset);
            });
        }
        "StartMatch" => {
            host(room, uid)?;
            start(app, room)?;
        }
        "AbortMatch" => {
            host(room, uid)?;
            ensure!(room.state == 1 || room.state == 2, "No active match");
            let ids: Vec<_> = room.users.iter().filter(|u| (2..=6).contains(&u.state)).map(|u| u.id).collect();
            for id in ids {
                user_state(app, room, id, 0);
                user_notify(app, id, "GameplayAborted", 1, |w| {
                    w.int(1);
                });
            }
            stop_countdowns(app, room);
            room.results_item = None;
            state(app, room, 0);
        }
        "AbortGameplay" => {
            ensure!((2..=6).contains(&room.users[index].state), "Not in gameplay");
            user_state(app, room, uid, 0);
            update_gameplay(app, room);
        }
        "AddPlaylistItem" | "EditPlaylistItem" => {
            ensure!(room.matchmaking.is_none(), "Matchmaking controls its playlist");
            let mut item = Item::read(&mut inv.args)?;
            validate_item(app, &mut item).await?;
            if inv.target == "AddPlaylistItem" {
                ensure!(room.settings.queue != 0 || room.host == uid, "Only host can add items");
                let limit = if room.host == uid { 50 } else { 3 };
                ensure!(room.playlist.iter().filter(|i| i.owner == uid && !i.expired).count() < limit, "Playlist limit reached");
                item.id = room.next_item;
                room.next_item += 1;
                item.owner = uid;
                item.expired = false;
                item.played = None;
                item.order = 65535;
                notify(app, room, "PlaylistItemAdded", 1, |w| item.write(w));
                room.playlist.push(item);
            } else {
                let pos = room.playlist.iter().position(|i| i.id == item.id).ok_or_else(|| anyhow::anyhow!("Item not found"))?;
                let old = &room.playlist[pos];
                ensure!(!old.expired && (old.owner == uid || room.host == uid), "Cannot edit this item");
                ensure!(room.state == 0 || old.id != room.settings.item, "Current item is in play");
                item.owner = old.owner;
                item.order = old.order;
                notify(app, room, "PlaylistItemChanged", 1, |w| item.write(w));
                room.playlist[pos] = item;
                unready(app, room);
            }
            if room.state == 0 {
                room.reorder();
                settings_changed(app, room);
            }
        }
        "RemovePlaylistItem" => {
            let id = inv.args.int()?;
            let item = room.playlist.iter().find(|i| i.id == id).ok_or_else(|| anyhow::anyhow!("Item not found"))?;
            ensure!(room.matchmaking.is_none() && !item.expired && (item.owner == uid || room.host == uid), "Cannot remove item");
            ensure!(room.playlist.iter().filter(|i| !i.expired).count() > 1, "Cannot remove the last unplayed item");
            ensure!(room.state == 0 || id != room.settings.item, "Current item is in play");
            room.playlist.retain(|i| i.id != id);
            room.reorder();
            settings_changed(app, room);
            notify(app, room, "PlaylistItemRemoved", 1, |w| {
                w.int(id);
            });
        }
        "InvitePlayer" => {
            ensure!(room.matchmaking.is_none(), "Cannot invite to matchmaking rooms");
            let target = inv.args.int()? as i32;
            user_notify(app, target, "Invited", 3, |w| {
                w.int(uid.into()).int(room.id).str(&room.settings.password);
            });
        }
        "VoteToSkipIntro" => {
            ensure!(room.users[index].state == 5, "Not playing");
            room.users[index].voted = true;
            notify(app, room, "UserVotedToSkipIntro", 2, |w| {
                w.int(uid.into()).bool(true);
            });
            if room.users.iter().filter(|u| u.state == 5).all(|u| u.voted) {
                notify(app, room, "VoteToSkipIntroPassed", 0, |_| {});
            }
        }
        "SendMatchRequest" => request(app, room, uid, &mut inv.args)?,
        "MatchmakingToggleSelection" | "MatchmakingSkipToNextStage" | "DiscardCards" | "PlayCard" => {
            matchmaking::room_request(app, room, uid, inv.target, &mut inv.args)?
        }
        _ => bail!("Unknown multiplayer method: {}", inv.target),
    }
    persist(app, room).await?;
    conn.complete_void(inv.id);
    Ok(())
}

fn unready(app: &AppState, room: &mut Room) {
    let ready: Vec<_> = room.users.iter().filter(|u| u.state == 1).map(|u| u.id).collect();
    for user in ready {
        user_state(app, room, user, 0);
    }
}

fn request(app: &AppState, room: &mut Room, uid: i32, r: &mut super::msgpack::Reader<'_>) -> Result<()> {
    ensure!(r.array_len()? == 2, "Invalid request union");
    let tag = r.int()?;
    r.array_len()?;
    match tag {
        0 => {
            ensure!(room.settings.kind == 2 && !room.locked, "Teams are locked or unavailable");
            let team = r.int()?;
            ensure!((0..=1).contains(&team), "Invalid team");
            let user = room.users.iter_mut().find(|u| u.id == uid).expect("membership");
            user.team = Some(team);
            notify(app, room, "MatchUserStateChanged", 2, |w| {
                w.int(uid.into()).union(0).array(1).int(team);
            });
        }
        1 => {
            host(room, uid)?;
            ensure!(room.state == 0, "Match is in progress");
            let ticks = r.int()?;
            ensure!((0..=3_600_000_000).contains(&ticks), "Invalid countdown");
            countdown(app, room, 0, (ticks / 10_000_000) as u64, None);
        }
        2 => {
            host(room, uid)?;
            let id = r.int()?;
            ensure!(room.countdowns.iter().any(|c| c.id == id && c.tag == 0), "Countdown cannot be stopped");
            stop_countdowns(app, room);
        }
        3 => {
            let action = r.int()?;
            notify(app, room, "MatchEvent", 1, |w| {
                w.union(2).array(2).int(uid.into()).int(action);
            });
        }
        4 => {
            let start = r.pos();
            r.skip()?;
            notify(app, room, "MatchEvent", 1, |w| {
                w.union(3).array(2).int(uid.into()).raw(r.slice(start, r.pos()));
            });
        }
        5 => {
            host(room, uid)?;
            room.locked = r.bool()?;
            match_changed(app, room);
        }
        6 => {
            let max = r.opt_int()?.unwrap_or(100);
            ensure!((2..=100).contains(&max), "Invalid roll maximum");
            let roll = (uuid::Uuid::new_v4().as_u128() % max as u128) as i64 + 1;
            notify(app, room, "MatchEvent", 1, |w| {
                w.union(4).array(3).int(uid.into()).int(max).int(roll);
            });
        }
        7 => {
            ensure!(!room.locked, "Slots are locked");
            let index = r.int()? as usize;
            let slots = room.slots.as_mut().ok_or_else(|| anyhow::anyhow!("Room has no slots"))?;
            ensure!(index < slots.len() && slots[index].is_none(), "Slot unavailable");
            let old = slots.iter().position(|&u| u == Some(uid.into())).expect("member slot");
            slots.swap(index, old);
            match_changed(app, room);
        }
        _ => bail!("Unknown match request"),
    }
    Ok(())
}
