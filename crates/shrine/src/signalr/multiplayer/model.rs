use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::msgpack::{Reader, Writer};

#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    pub name: String,
    pub item: i64,
    pub password: String,
    pub kind: i64,
    pub queue: i64,
    pub auto_start: i64,
    pub auto_skip: bool,
    pub max: Option<i64>,
}
impl Settings {
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        ensure!(r.array_len()? == 8, "Invalid room settings");
        Ok(Self {
            name: r.str()?.into(),
            item: r.int()?,
            password: r.str()?.into(),
            kind: r.int()?,
            queue: r.int()?,
            auto_start: r.int()?,
            auto_skip: r.bool()?,
            max: r.opt_int()?,
        })
    }
    pub fn write(&self, w: &mut Writer) {
        w.array(8)
            .str(&self.name)
            .int(self.item)
            .str(&self.password)
            .int(self.kind)
            .int(self.queue)
            .int(self.auto_start)
            .bool(self.auto_skip)
            .opt_int(self.max);
    }
    pub fn validate(&self, users: usize) -> Result<()> {
        ensure!(!self.name.trim().is_empty() && self.name.chars().count() <= 100, "Room name must contain 1–100 characters");
        ensure!((0..=2).contains(&self.queue), "Invalid queue mode");
        ensure!(self.max.is_none_or(|m| (1..=16).contains(&m) && m >= users as i64), "Invalid participant limit");
        ensure!((0..=3_600_000_000).contains(&self.auto_start), "Invalid automatic start duration");
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: i64,
    pub owner: i32,
    pub map: i64,
    pub checksum: String,
    pub ruleset: i64,
    pub required: Value,
    pub allowed: Value,
    pub expired: bool,
    pub order: i64,
    pub played: Option<i64>,
    pub stars: f64,
    pub freestyle: bool,
}
impl Item {
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        ensure!(r.array_len()? == 12, "Invalid playlist item");
        let mut item = Self {
            id: r.int()?,
            owner: r.int()? as i32,
            map: r.int()?,
            checksum: r.str()?.into(),
            ruleset: r.int()?,
            required: r.api_mods()?,
            allowed: r.api_mods()?,
            expired: r.bool()?,
            order: r.int()?,
            played: None,
            stars: 0.0,
            freestyle: false,
        };
        r.skip()?;
        item.stars = r.float()?;
        item.freestyle = r.bool()?;
        Ok(item)
    }
    pub fn write(&self, w: &mut Writer) {
        w.array(12)
            .int(self.id)
            .int(self.owner.into())
            .int(self.map)
            .str(&self.checksum)
            .int(self.ruleset)
            .api_mods(&self.required)
            .api_mods(&self.allowed)
            .bool(self.expired)
            .int(self.order);
        if let Some(time) = self.played {
            w.datetime(time);
        } else {
            w.nil();
        }
        w.float(self.stars).bool(self.freestyle);
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct User {
    pub id: i32,
    pub state: i64,
    pub availability: i64,
    pub progress: Option<f64>,
    pub mods: Value,
    pub team: Option<i64>,
    pub ruleset: Option<i64>,
    pub map: Option<i64>,
    pub voted: bool,
}
impl User {
    pub fn new(id: i32) -> Self {
        Self { id, state: 0, availability: 0, progress: None, mods: json!([]), team: None, ruleset: None, map: None, voted: false }
    }
    pub fn write(&self, w: &mut Writer) {
        w.array(9).int(self.id.into()).int(self.state).array(2).int(self.availability);
        if let Some(p) = self.progress {
            w.float(p);
        } else {
            w.nil();
        }
        w.api_mods(&self.mods);
        self.write_team(w);
        w.opt_int(self.ruleset).opt_int(self.map).bool(self.voted).int(0);
    }
    pub fn write_team(&self, w: &mut Writer) {
        if let Some(team) = self.team {
            w.union(0).array(1).int(team);
        } else {
            w.nil();
        }
    }
    pub fn change_state(&mut self, new: i64) -> Result<bool> {
        let old = self.state;
        if new == old || (new == 0 && (2..=6).contains(&old)) || ([3, 4].contains(&new) && !(2..=6).contains(&old)) {
            return Ok(false);
        }
        ensure!(
            match new {
                0 => !(2..=6).contains(&old),
                1 => old == 0,
                3 => old == 2,
                4 => old == 3,
                6 => old == 5,
                8 => old == 0 || old == 1,
                _ => false,
            },
            "Invalid user state transition {old} → {new}"
        );
        self.state = new;
        Ok(true)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Countdown {
    pub id: i64,
    pub tag: i64,
    pub deadline: i64,
    pub stage: Option<i64>,
}
impl Countdown {
    pub fn write(&self, w: &mut Writer) {
        w.union(self.tag)
            .array(if self.stage.is_some() { 3 } else { 2 })
            .int(self.id)
            .int((self.deadline - crate::online::now()).max(0) * 10_000_000);
        if let Some(stage) = self.stage {
            w.int(stage);
        }
    }
}

/// `RankedPlayDamageInfo`.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Damage {
    pub damage: i64,
    pub raw: i64,
    pub old_life: i64,
    pub new_life: i64,
    pub direct: i64,
    pub multiplier: f64,
    pub bonus: i64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RankedUser {
    pub rating: i64,
    pub after: i64,
    pub life: i64,
    pub hand: Vec<String>,
    pub wins: i64,
    pub damage: Option<Damage>,
    pub rounds: BTreeMap<i64, RoundScore>,
}
impl RankedUser {
    pub fn new(rating: i64) -> Self {
        Self { rating, after: rating, life: 1_000_000, hand: Vec::new(), wins: 0, damage: None, rounds: BTreeMap::new() }
    }
    /// The official server's `RankedPlayMatchController.Damage`: every player gets a damage info
    /// each round (lazer's results screen dereferences both), and a player at full life survives one hit.
    pub fn take_damage(&mut self, direct: i64, multiplier: f64, bonus: i64) {
        let damage = (direct as f64 * multiplier).ceil() as i64 + bonus;
        let new_life = (self.life - damage).max(if self.life == 1_000_000 { 1 } else { 0 });
        self.damage = Some(Damage { damage, raw: direct + bonus, old_life: self.life, new_life, direct, multiplier, bonus });
        self.life = new_life;
    }
    pub fn write(&self, w: &mut Writer) {
        w.array(7).int(self.rating).int(self.life).array(self.hand.len());
        for card in &self.hand {
            w.array(1).str(card);
        }
        w.int(self.after);
        if let Some(d) = self.damage {
            w.array(7).int(d.damage).int(d.raw).int(d.old_life).int(d.new_life).int(d.direct).float(d.multiplier).int(d.bonus);
        } else {
            w.nil();
        }
        w.int(self.wins).float(0.5 * (self.wins + 1) as f64);
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RoundScore {
    pub placement: i64,
    pub score: i64,
    pub accuracy: f64,
    pub combo: i64,
    pub statistics: BTreeMap<i64, i64>,
}

impl RoundScore {
    pub fn write(&self, w: &mut Writer, round: i64) {
        w.array(6).int(round).int(self.placement).int(self.score).float(self.accuracy).int(self.combo).map(self.statistics.len());
        for (result, count) in &self.statistics {
            w.int(*result).int(*count);
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Matchmaking {
    pub pool: i64,
    pub stage: i64,
    pub round: i64,
    pub players: BTreeMap<i32, RankedUser>,
    pub cards: BTreeMap<String, Item>,
    pub drawn: BTreeSet<String>,
    pub active: i32,
    pub rated: bool,
    pub winner: Option<i32>,
    pub selections: BTreeMap<i32, i64>,
    pub discarded: BTreeSet<i32>,
    pub accepted: BTreeSet<i32>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Room {
    pub id: i64,
    pub state: i64,
    pub settings: Settings,
    pub users: Vec<User>,
    pub host: i32,
    pub playlist: Vec<Item>,
    pub countdowns: Vec<Countdown>,
    pub channel: i64,
    pub category: String,
    pub description: String,
    pub starts: i64,
    pub ends: Option<i64>,
    pub locked: bool,
    pub slots: Option<Vec<Option<i64>>>,
    pub matchmaking: Option<Matchmaking>,
    pub participants: BTreeSet<i32>,
    pub results_item: Option<i64>,
    pub next_item: i64,
    pub next_countdown: i64,
}
impl Room {
    /// Everyone who took part: past participants, users in the room now and ranked players.
    pub fn everyone(&self) -> BTreeSet<i32> {
        self.participants
            .iter()
            .copied()
            .chain(self.users.iter().map(|u| u.id))
            .chain(self.matchmaking.iter().flat_map(|m| m.players.keys().copied()))
            .collect()
    }

    pub fn read(r: &mut Reader<'_>, host: i32) -> Result<Self> {
        ensure!(r.array_len()? == 9, "Invalid room");
        r.int()?;
        r.int()?;
        let settings = Settings::read(r)?;
        let users = r.array_len()?;
        ensure!(users == 0, "New room must not contain users");
        r.skip()?;
        r.skip()?;
        let count = r.array_len()?;
        ensure!(count > 0 && count <= 50, "A room requires 1–50 playlist items");
        let mut playlist = Vec::with_capacity(count);
        for _ in 0..count {
            playlist.push(Item::read(r)?);
        }
        r.skip()?;
        r.int()?;
        Ok(Self::new(settings, playlist, host, "realtime".into()))
    }
    pub fn new(settings: Settings, playlist: Vec<Item>, host: i32, category: String) -> Self {
        Self {
            id: 0,
            state: 0,
            settings,
            users: Vec::new(),
            host,
            playlist,
            countdowns: Vec::new(),
            channel: 0,
            category,
            description: String::new(),
            starts: crate::online::now(),
            ends: None,
            locked: false,
            slots: None,
            matchmaking: None,
            participants: BTreeSet::new(),
            results_item: None,
            next_item: 1,
            next_countdown: 1,
        }
    }
    pub fn write(&self, w: &mut Writer) {
        w.array(9).int(self.id).int(self.state);
        self.settings.write(w);
        w.array(self.users.len());
        for user in &self.users {
            user.write(w);
        }
        if let Some(host) = self.users.iter().find(|u| u.id == self.host) {
            host.write(w);
        } else {
            w.nil();
        }
        self.write_match(w);
        w.array(self.playlist.len());
        for item in &self.playlist {
            item.write(w);
        }
        w.array(self.countdowns.len());
        for countdown in &self.countdowns {
            countdown.write(w);
        }
        w.int(self.channel);
    }
    pub fn write_match(&self, w: &mut Writer) {
        if let Some(m) = &self.matchmaking {
            if self.settings.kind == 4 {
                w.union(2).array(7).int(m.stage).int(m.round).float(0.5 * m.round.max(1) as f64).map(m.players.len());
                for (id, user) in &m.players {
                    w.int((*id).into());
                    user.write(w);
                }
                w.int(m.active.into())
                    .float(self.playlist.iter().map(|i| i.stars).sum::<f64>() / self.playlist.len().max(1) as f64)
                    .opt_int(m.winner.map(Into::into));
            } else {
                w.union(1).array(6).int(m.stage).int(m.round).array(self.playlist.len());
                for item in &self.playlist {
                    w.int(item.id);
                }
                w.int(self.settings.item).array(1).map(m.players.len());
                for (id, user) in &m.players {
                    let placement = m.winner.map(|winner| if winner == *id { 1 } else { 2 });
                    w.int((*id).into()).array(5).int((*id).into()).opt_int(placement).int(user.wins).array(1).map(user.rounds.len());
                    for (round, score) in &user.rounds {
                        w.int(*round);
                        score.write(w, *round);
                    }
                    w.nil();
                }
                w.int(self.settings.item);
            }
        } else {
            w.union(if self.settings.kind == 2 { 0 } else { 3 }).array(3);
            if self.settings.kind == 2 {
                w.array(2).array(2).int(0).str("Red").array(2).int(1).str("Blue");
            } else {
                w.nil();
            }
            w.bool(self.locked);
            if let Some(slots) = &self.slots {
                w.array(slots.len());
                for id in slots {
                    w.opt_int(*id);
                }
            } else {
                w.nil();
            }
        }
    }
    pub fn reorder(&mut self) {
        let mut indexes: Vec<usize> = self.playlist.iter().enumerate().filter(|(_, i)| !i.expired).map(|(n, _)| n).collect();
        indexes.sort_by_key(|&n| self.playlist[n].id);
        if self.settings.queue == 2 {
            let mut groups: Vec<Vec<usize>> = Vec::new();
            for n in indexes {
                if let Some(g) = groups.iter_mut().find(|g| self.playlist[g[0]].owner == self.playlist[n].owner) {
                    g.push(n);
                } else {
                    groups.push(vec![n]);
                }
            }
            groups.sort_by_key(|g| (self.playlist[g[0]].order, self.playlist[g[0]].id));
            indexes = Vec::new();
            for depth in 0..groups.iter().map(Vec::len).max().unwrap_or(0) {
                for group in &groups {
                    if let Some(n) = group.get(depth) {
                        indexes.push(*n);
                    }
                }
            }
        }
        for (order, n) in indexes.iter().enumerate() {
            self.playlist[*n].order = order as i64;
        }
        if let Some(&n) = indexes.first() {
            self.settings.item = self.playlist[n].id;
        }
    }
}
