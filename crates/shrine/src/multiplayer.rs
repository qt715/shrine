//! stable multiplayer matches.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use anyhow::Result;
use dashmap::DashMap;
use parking_lot::Mutex;
use shrine_bancho::client::ClientPacket as P;
use shrine_bancho::server as packets;
use shrine_bancho::types::SCORE_FRAME_SLOT_OFFSET;
use shrine_bancho::types::{MATCH_SLOTS, MatchData, Slot, slot_status as ss, team, team_type};

use crate::online::Session;
use crate::scoring::mods;
use crate::state::AppState;

pub struct Match {
    pub data: MatchData,
    pub loaded: HashSet<i32>,
    pub skipped: HashSet<i32>,
}

impl Match {
    pub fn channel(&self) -> String {
        format!("#mp_{}", self.data.id)
    }

    fn slot_of(&self, user_id: i32) -> Option<usize> {
        self.data.slots.iter().position(|s| s.has_player() && s.user_id == user_id)
    }

    fn players(&self) -> Vec<i32> {
        self.data.slots.iter().filter(|s| s.has_player()).map(|s| s.user_id).collect()
    }

    fn playing(&self) -> Vec<i32> {
        self.data.slots.iter().filter(|s| s.status == ss::PLAYING).map(|s| s.user_id).collect()
    }

    fn is_team_mode(&self) -> bool {
        matches!(self.data.team_type, team_type::TEAM_VS | team_type::TAG_TEAM_VS)
    }

    fn unready_all(&mut self, keep_host: bool) {
        let host = self.data.host_id;
        for slot in &mut self.data.slots {
            if slot.status == ss::READY && !(keep_host && slot.user_id == host) {
                slot.status = ss::NOT_READY;
            }
        }
    }
}

#[derive(Default)]
pub struct Matches {
    matches: DashMap<i32, Arc<Mutex<Match>>>,
    next_id: AtomicI32,
}

impl Matches {
    pub fn get(&self, id: i32) -> Option<Arc<Mutex<Match>>> {
        self.matches.get(&id).map(|m| m.clone())
    }

    pub fn all(&self) -> Vec<Arc<Mutex<Match>>> {
        self.matches.iter().map(|m| m.clone()).collect()
    }

    fn allocate_id(&self) -> i32 {
        loop {
            // Match ids are i16 on the wire.
            let id = self.next_id.fetch_add(1, Ordering::Relaxed) % i32::from(i16::MAX) + 1;
            if !self.matches.contains_key(&id) {
                return id;
            }
        }
    }
}

/// Sends the match to its members (with password) and the lobby (without).
fn broadcast_update(app: &AppState, m: &Match) {
    let full = packets::update_match(&m.data, true);
    let members = m.players();
    for id in &members {
        if let Some(s) = app.online.stable(*id) {
            s.enqueue(&full);
        }
    }
    let public = packets::update_match(&m.data, false);
    for s in app.online.stable_sessions() {
        if s.state.lock().in_lobby && !members.contains(&s.id()) {
            s.enqueue(&public);
        }
    }
}

fn send_to(app: &AppState, ids: &[i32], data: &[u8]) {
    for id in ids {
        if let Some(s) = app.online.stable(*id) {
            s.enqueue(data);
        }
    }
}

fn lobby_broadcast(app: &AppState, data: &[u8]) {
    for s in app.online.stable_sessions() {
        if s.state.lock().in_lobby {
            s.enqueue(data);
        }
    }
}

fn join(app: &AppState, session: &Arc<Session>, m: &Arc<Mutex<Match>>, password: Option<&str>) -> bool {
    let channel = {
        let mut guard = m.lock();
        if let Some(pw) = password
            && !guard.data.password.is_empty()
            && guard.data.password != pw
            && !session.identity.is_staff
        {
            return false;
        }
        let Some(slot) = guard.data.slots.iter().position(|s| s.status == ss::OPEN) else {
            return false;
        };
        let team = if guard.is_team_mode() { team::RED } else { team::NEUTRAL };
        guard.data.slots[slot] = Slot { status: ss::NOT_READY, team, user_id: session.id(), mods: 0 };
        session.state.lock().match_id = Some(i32::from(guard.data.id));
        session.enqueue(&packets::match_join_success(&guard.data));
        broadcast_update(app, &guard);
        guard.channel()
    };
    app.online.join_channel(session, &channel);
    true
}

/// Removes the session from its match, transferring host or disposing as needed.
pub fn leave(app: &AppState, session: &Arc<Session>) {
    let Some(match_id) = session.state.lock().match_id.take() else { return };
    let Some(m) = app.matches.get(match_id) else { return };
    let channel = {
        let mut guard = m.lock();
        if let Some(slot) = guard.slot_of(session.id()) {
            let locked = guard.data.slots[slot].status == ss::LOCKED;
            guard.data.slots[slot] = Slot { status: if locked { ss::LOCKED } else { ss::OPEN }, ..Slot::default() };
        }
        guard.loaded.remove(&session.id());
        guard.skipped.remove(&session.id());
        guard.channel()
    };
    app.online.leave_channel(session, &channel, true);

    let mut guard = m.lock();
    let players = guard.players();
    if players.is_empty() {
        drop(guard);
        app.matches.matches.remove(&match_id);
        app.online.remove_channel(&channel);
        lobby_broadcast(app, &packets::dispose_match(match_id));
        return;
    }
    if guard.data.host_id == session.id() {
        guard.data.host_id = players[0];
        send_to(app, &players[..1], &packets::match_transfer_host());
    }
    if guard.data.in_progress {
        check_all_loaded(app, &mut guard);
        check_all_skipped(app, &mut guard);
        check_complete(app, &mut guard);
    }
    broadcast_update(app, &guard);
}

fn check_all_loaded(app: &AppState, m: &mut Match) {
    let playing = m.playing();
    if !playing.is_empty() && playing.iter().all(|id| m.loaded.contains(id)) {
        send_to(app, &playing, &packets::match_all_players_loaded());
        m.loaded.clear();
    }
}

fn check_all_skipped(app: &AppState, m: &mut Match) {
    let playing = m.playing();
    if !playing.is_empty() && playing.iter().all(|id| m.skipped.contains(id)) {
        send_to(app, &playing, &packets::match_skip());
        m.skipped.clear();
    }
}

fn check_complete(app: &AppState, m: &mut Match) {
    if m.data.slots.iter().any(|s| s.status == ss::PLAYING) {
        return;
    }
    let finished: Vec<i32> = m.data.slots.iter().filter(|s| s.status == ss::COMPLETE).map(|s| s.user_id).collect();
    for slot in &mut m.data.slots {
        if slot.status == ss::COMPLETE {
            slot.status = ss::NOT_READY;
        }
    }
    m.data.in_progress = false;
    m.loaded.clear();
    m.skipped.clear();
    send_to(app, &finished, &packets::match_complete());
    broadcast_update(app, m);
}

pub async fn handle(app: &AppState, session: &Arc<Session>, packet: P) -> Result<()> {
    match packet {
        P::JoinLobby => {
            session.state.lock().in_lobby = true;
            for m in app.matches.all() {
                session.enqueue(&packets::new_match(&m.lock().data));
            }
        }
        P::PartLobby => session.state.lock().in_lobby = false,
        P::CreateMatch(mut data) => {
            leave(app, session);
            let id = app.matches.allocate_id();
            data.id = id as i16;
            data.host_id = session.id();
            data.in_progress = false;
            for slot in &mut data.slots {
                *slot = Slot { status: if slot.status == ss::LOCKED { ss::LOCKED } else { ss::OPEN }, ..Slot::default() };
            }
            let m = Arc::new(Mutex::new(Match { data, loaded: HashSet::new(), skipped: HashSet::new() }));
            let (channel, topic) = {
                let g = m.lock();
                (g.channel(), format!("Multiplayer: {}", g.data.name))
            };
            app.online.create_channel(&channel, &topic, false, true);
            app.matches.matches.insert(id, m.clone());
            let password = m.lock().data.password.clone();
            if !join(app, session, &m, Some(&password)) {
                session.enqueue(&packets::match_join_fail());
                return Ok(());
            }
            lobby_broadcast(app, &packets::new_match(&m.lock().data));
            tracing::info!(user = %session.identity.username, id, "created match");
        }
        P::JoinMatch { id, password } => {
            let joined = match app.matches.get(id) {
                Some(m) if session.state.lock().match_id != Some(id) => {
                    leave(app, session);
                    join(app, session, &m, Some(&password))
                }
                _ => false,
            };
            if !joined {
                session.enqueue(&packets::match_join_fail());
            }
        }
        P::PartMatch => leave(app, session),
        other => {
            let Some(match_id) = session.state.lock().match_id else { return Ok(()) };
            let Some(m) = app.matches.get(match_id) else { return Ok(()) };
            in_match(app, session, &m, other);
        }
    }
    Ok(())
}

fn in_match(app: &AppState, session: &Arc<Session>, m: &Arc<Mutex<Match>>, packet: P) {
    let mut guard = m.lock();
    let me = session.id();
    let Some(my_slot) = guard.slot_of(me) else { return };
    let is_host = guard.data.host_id == me;
    match packet {
        P::MatchChangeSlot(target) => {
            let Ok(target) = usize::try_from(target) else { return };
            if target >= MATCH_SLOTS || guard.data.slots[target].status != ss::OPEN {
                return;
            }
            let mut slot = guard.data.slots[my_slot];
            if slot.status == ss::READY {
                slot.status = ss::NOT_READY;
            }
            guard.data.slots[target] = slot;
            guard.data.slots[my_slot] = Slot { status: ss::OPEN, ..Slot::default() };
        }
        P::MatchReady => guard.data.slots[my_slot].status = ss::READY,
        P::MatchNotReady => guard.data.slots[my_slot].status = ss::NOT_READY,
        P::MatchNoBeatmap => guard.data.slots[my_slot].status = ss::NO_MAP,
        P::MatchHasBeatmap => guard.data.slots[my_slot].status = ss::NOT_READY,
        P::MatchLock(target) => {
            let Ok(target) = usize::try_from(target) else { return };
            if !is_host || target >= MATCH_SLOTS || target == my_slot {
                return;
            }
            let slot = guard.data.slots[target];
            if slot.has_player() {
                // Locking an occupied slot kicks its player.
                let kicked = slot.user_id;
                drop(guard);
                if let Some(s) = app.online.stable(kicked) {
                    leave(app, &s);
                }
                guard = m.lock();
                guard.data.slots[target].status = ss::LOCKED;
            } else {
                guard.data.slots[target].status = if slot.status == ss::LOCKED { ss::OPEN } else { ss::LOCKED };
            }
        }
        P::MatchChangeSettings(new) => {
            if !is_host {
                return;
            }
            let map_changed = new.map_md5 != guard.data.map_md5 || new.map_id != guard.data.map_id;
            if map_changed {
                guard.unready_all(false);
            }
            if new.freemods != guard.data.freemods {
                if new.freemods {
                    let shared = guard.data.mods as u32 & mods::SPEED;
                    let rest = guard.data.mods & !(mods::SPEED as i32);
                    for slot in guard.data.slots.iter_mut().filter(|s| s.has_player()) {
                        slot.mods = rest;
                    }
                    guard.data.mods = shared as i32;
                } else {
                    let host_mods = guard.data.slots[my_slot].mods;
                    guard.data.mods = (guard.data.mods & mods::SPEED as i32) | host_mods;
                    for slot in &mut guard.data.slots {
                        slot.mods = 0;
                    }
                }
                guard.data.freemods = new.freemods;
            }
            if new.team_type != guard.data.team_type {
                let teams = matches!(new.team_type, team_type::TEAM_VS | team_type::TAG_TEAM_VS);
                for (i, slot) in guard.data.slots.iter_mut().enumerate().filter(|(_, s)| s.has_player()) {
                    slot.team = if !teams {
                        team::NEUTRAL
                    } else if i % 2 == 0 {
                        team::RED
                    } else {
                        team::BLUE
                    };
                }
                guard.data.team_type = new.team_type;
            }
            guard.data.name = new.name;
            guard.data.map_name = new.map_name;
            guard.data.map_id = new.map_id;
            guard.data.map_md5 = new.map_md5;
            guard.data.mode = new.mode;
            guard.data.win_condition = new.win_condition;
            guard.data.seed = new.seed;
        }
        P::MatchChangePassword(new) => {
            if !is_host {
                return;
            }
            guard.data.password = new.password;
            send_to(app, &guard.players(), &packets::match_change_password(&guard.data.password));
        }
        P::MatchChangeMods(new_mods) => {
            if guard.data.freemods {
                if is_host {
                    guard.data.mods = new_mods & mods::SPEED as i32;
                }
                guard.data.slots[my_slot].mods = new_mods & !(mods::SPEED as i32);
            } else if is_host {
                guard.data.mods = new_mods;
            } else {
                return;
            }
        }
        P::MatchChangeTeam => {
            let slot = &mut guard.data.slots[my_slot];
            slot.team = if slot.team == team::RED { team::BLUE } else { team::RED };
        }
        P::MatchTransferHost(target) => {
            let Ok(target) = usize::try_from(target) else { return };
            if !is_host || target >= MATCH_SLOTS || !guard.data.slots[target].has_player() {
                return;
            }
            let new_host = guard.data.slots[target].user_id;
            guard.data.host_id = new_host;
            send_to(app, &[new_host], &packets::match_transfer_host());
        }
        P::MatchStart => {
            if !is_host || guard.data.in_progress {
                return;
            }
            for slot in guard.data.slots.iter_mut().filter(|s| s.has_player() && s.status != ss::NO_MAP) {
                slot.status = ss::PLAYING;
            }
            guard.data.in_progress = true;
            guard.loaded.clear();
            guard.skipped.clear();
            send_to(app, &guard.playing(), &packets::match_start(&guard.data));
        }
        P::MatchLoadComplete => {
            guard.loaded.insert(me);
            check_all_loaded(app, &mut guard);
            return;
        }
        P::MatchSkipRequest => {
            guard.skipped.insert(me);
            send_to(app, &guard.players(), &packets::match_player_skipped(me));
            check_all_skipped(app, &mut guard);
            return;
        }
        P::MatchFailed => {
            send_to(app, &guard.playing(), &packets::match_player_failed(my_slot as i32));
            return;
        }
        P::MatchScoreUpdate(mut frame) => {
            if let Some(b) = frame.get_mut(SCORE_FRAME_SLOT_OFFSET) {
                *b = my_slot as u8;
            }
            send_to(app, &guard.players(), &packets::match_score_update(&frame));
            return;
        }
        P::MatchComplete => {
            if guard.data.slots[my_slot].status == ss::PLAYING {
                guard.data.slots[my_slot].status = ss::COMPLETE;
            }
            check_complete(app, &mut guard);
            return;
        }
        _ => return,
    }
    broadcast_update(app, &guard);
}
