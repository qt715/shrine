//! In-memory state of connected clients: sessions, chat channels and the
//! glue that delivers packets/events to them.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Instant;

use dashmap::DashMap;
use parking_lot::Mutex;
use shrine_bancho::server::{self as packets, Presence, Stats};
use shrine_bancho::types::{Message, Status};
use tokio::sync::mpsc;

use crate::country;
use crate::users::{BOT_ID, User};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClientKind {
    Stable,
    Lazer,
}

#[derive(Debug, Clone, Default)]
pub struct ModeStats {
    pub ranked_score: i64,
    pub total_score: i64,
    pub playcount: i64,
    pub playtime: i64,
    pub total_hits: i64,
    pub max_combo: i64,
    /// Percentage, 0 ..= 100.
    pub accuracy: f64,
    pub pp: f64,
    pub rank: i64,
    pub count_xh: i64,
    pub count_x: i64,
    pub count_sh: i64,
    pub count_s: i64,
    pub count_a: i64,
}

/// Immutable-ish identity of the logged in user.
#[derive(Debug, Clone)]
pub struct Identity {
    pub id: i32,
    pub username: String,
    pub country: String,
    pub client_privileges: i32,
    pub is_staff: bool,
    pub is_bot: bool,
}

impl Identity {
    pub fn from_user(user: &User) -> Self {
        Self {
            id: user.id32(),
            username: user.username.clone(),
            country: user.country.clone(),
            client_privileges: user.client_privileges(),
            is_staff: user.is_staff(),
            is_bot: user.is_bot,
        }
    }
}

#[derive(Debug, Default)]
pub struct SessionState {
    pub status: Status,
    pub utc_offset: i8,
    pub channels: HashSet<String>,
    pub spectating: Option<i32>,
    pub spectators: BTreeSet<i32>,
    pub match_id: Option<i32>,
    pub in_lobby: bool,
    pub away_message: Option<String>,
    pub block_non_friend_pms: bool,
    pub friends: HashSet<i32>,
    pub stats: [ModeStats; 4],
    /// Beatmap the user last `/np`'d to the bot, for `!with`.
    pub last_np: Option<(i64, u8)>,
    pub silence_end: i64,
}

pub struct Session {
    pub token: String,
    pub kind: ClientKind,
    pub identity: Identity,
    pub login_time: Instant,
    polled: Polled,
    pub state: Mutex<SessionState>,
    /// Notification websocket of a lazer client, if connected.
    pub lazer_events: Mutex<Option<mpsc::UnboundedSender<serde_json::Value>>>,
}

/// What every bancho poll writes, on a cache line of its own: other threads read `identity`
/// (online lists, presence) and would otherwise lose that line to each poll's writes.
#[repr(align(64))]
struct Polled {
    last_seen: AtomicI64,
    /// Pending bancho packets (stable only).
    queue: Mutex<Vec<u8>>,
}

impl Session {
    pub fn new(token: String, kind: ClientKind, identity: Identity, state: SessionState) -> Self {
        Self {
            token,
            kind,
            identity,
            login_time: Instant::now(),
            polled: Polled { last_seen: AtomicI64::new(now()), queue: Mutex::new(Vec::new()) },
            state: Mutex::new(state),
            lazer_events: Mutex::new(None),
        }
    }

    pub fn id(&self) -> i32 {
        self.identity.id
    }

    /// Most polls land in the same second as the last one; skipping the unchanged store keeps
    /// the line shared instead of taking it exclusive on every poll.
    pub fn touch(&self) {
        let now = now();
        if self.polled.last_seen.load(Ordering::Relaxed) != now {
            self.polled.last_seen.store(now, Ordering::Relaxed);
        }
    }

    pub fn last_seen(&self) -> i64 {
        self.polled.last_seen.load(Ordering::Relaxed)
    }

    pub fn enqueue(&self, data: &[u8]) {
        if self.kind == ClientKind::Stable {
            self.polled.queue.lock().extend_from_slice(data);
        }
    }

    pub fn dequeue(&self) -> Vec<u8> {
        std::mem::take(&mut *self.polled.queue.lock())
    }

    pub fn send_lazer_event(&self, event: serde_json::Value) {
        if let Some(tx) = self.lazer_events.lock().as_ref() {
            let _ = tx.send(event);
        }
    }

    pub fn presence(&self) -> Presence {
        let state = self.state.lock();
        let mode = state.status.mode.min(3);
        Presence {
            user_id: self.id(),
            username: self.identity.username.clone(),
            utc_offset: state.utc_offset,
            country: country::bancho_index(&self.identity.country),
            privileges: self.identity.client_privileges as u8,
            mode,
            longitude: 0.0,
            latitude: 0.0,
            global_rank: state.stats[mode as usize].rank as i32,
        }
    }

    pub fn stats(&self) -> Stats {
        let state = self.state.lock();
        let mode = state.status.mode.min(3);
        let s = &state.stats[mode as usize];
        Stats {
            user_id: self.id(),
            action: state.status.action,
            info_text: state.status.info_text.clone(),
            map_md5: state.status.map_md5.clone(),
            mods: state.status.mods,
            mode,
            map_id: state.status.map_id,
            ranked_score: s.ranked_score,
            accuracy: (s.accuracy / 100.0) as f32,
            playcount: s.playcount as i32,
            total_score: s.total_score,
            global_rank: s.rank as i32,
            pp: s.pp.round().clamp(0.0, f64::from(u16::MAX)) as u16,
        }
    }

    pub fn presence_and_stats_packets(&self) -> Vec<u8> {
        let mut out = packets::user_presence(&self.presence());
        out.extend(packets::user_stats(&self.stats()));
        out
    }
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[derive(Debug)]
pub struct Channel {
    /// Numeric id for lazer's chat API.
    pub id: i64,
    /// Internal name, e.g. `#osu`, `#mp_12`, `#spec_3`.
    pub name: String,
    pub topic: String,
    pub auto_join: bool,
    /// Instanced channels (multiplayer/spectator) are hidden from channel lists.
    pub instance: bool,
    pub members: HashSet<(i32, ClientKind)>,
    pub bots: HashSet<i32>,
}

impl Channel {
    /// Name as shown to stable, which only knows the generic instance names.
    pub fn display_name(&self) -> &str {
        if self.name.starts_with("#mp_") {
            "#multiplayer"
        } else if self.name.starts_with("#spec_") {
            "#spectator"
        } else {
            &self.name
        }
    }

    pub fn user_count(&self) -> i16 {
        let users: HashSet<i32> = self.members.iter().map(|(id, _)| *id).collect();
        users.len().min(i16::MAX as usize) as i16
    }
}

/// All online sessions and channels.
#[derive(Default)]
pub struct Online {
    pub by_token: DashMap<String, Arc<Session>>,
    stable: crate::state::IdMap<i32, Arc<Session>>,
    lazer: crate::state::IdMap<i32, Arc<Session>>,
    pub channels: DashMap<String, Arc<Mutex<Channel>>>,
    next_channel_id: AtomicI64,
}

impl Online {
    pub fn new() -> Self {
        Self { next_channel_id: AtomicI64::new(1), ..Self::default() }
    }

    pub fn insert(&self, session: Arc<Session>) {
        self.by_token.insert(session.token.clone(), session.clone());
        let map = match session.kind {
            ClientKind::Stable => &self.stable,
            ClientKind::Lazer => &self.lazer,
        };
        if let Some(old) = map.insert(session.id(), session) {
            self.by_token.remove(&old.token);
        }
    }

    pub fn remove(&self, session: &Session) {
        self.by_token.remove(&session.token);
        let map = match session.kind {
            ClientKind::Stable => &self.stable,
            ClientKind::Lazer => &self.lazer,
        };
        map.remove_if(&session.id(), |_, s| s.token == session.token);
        for channel in self.channels.iter() {
            channel.lock().members.remove(&(session.id(), session.kind));
        }
    }

    pub fn by_token(&self, token: &str) -> Option<Arc<Session>> {
        self.by_token.get(token).map(|s| s.clone())
    }

    pub fn stable(&self, user_id: i32) -> Option<Arc<Session>> {
        self.stable.get(&user_id).map(|s| s.clone())
    }

    pub fn lazer(&self, user_id: i32) -> Option<Arc<Session>> {
        self.lazer.get(&user_id).map(|s| s.clone())
    }

    /// Prefer the stable session (it carries live status), else lazer.
    pub fn any(&self, user_id: i32) -> Option<Arc<Session>> {
        self.stable(user_id).or_else(|| self.lazer(user_id))
    }

    pub fn is_online(&self, user_id: i32) -> bool {
        user_id == BOT_ID || self.stable.contains_key(&user_id) || self.lazer.contains_key(&user_id)
    }

    pub fn stable_sessions(&self) -> Vec<Arc<Session>> {
        self.stable.iter().map(|s| s.clone()).collect()
    }

    pub fn lazer_sessions(&self) -> Vec<Arc<Session>> {
        self.lazer.iter().map(|s| s.clone()).collect()
    }

    /// One session per online user (stable preferred), excluding the bot.
    pub fn users(&self) -> Vec<Arc<Session>> {
        let mut out = self.stable_sessions();
        out.extend(self.lazer.iter().filter(|s| !self.stable.contains_key(s.key())).map(|s| s.clone()));
        out
    }

    pub fn broadcast_stable(&self, data: &[u8], except: Option<i32>) {
        for s in self.stable.iter() {
            if Some(*s.key()) != except {
                s.enqueue(data);
            }
        }
    }

    pub fn create_channel(&self, name: &str, topic: &str, auto_join: bool, instance: bool) -> Arc<Mutex<Channel>> {
        self.channels
            .entry(name.to_owned())
            .or_insert_with(|| {
                Arc::new(Mutex::new(Channel {
                    id: self.next_channel_id.fetch_add(1, Ordering::Relaxed),
                    name: name.to_owned(),
                    topic: topic.to_owned(),
                    auto_join,
                    instance,
                    members: HashSet::new(),
                    bots: HashSet::new(),
                }))
            })
            .clone()
    }

    pub fn channel(&self, name: &str) -> Option<Arc<Mutex<Channel>>> {
        self.channels.get(name).map(|c| c.clone())
    }

    pub fn channel_by_id(&self, id: i64) -> Option<Arc<Mutex<Channel>>> {
        self.channels.iter().find(|c| c.lock().id == id).map(|c| c.clone())
    }

    pub fn remove_channel(&self, name: &str) {
        self.channels.remove(name);
    }

    /// Adds `session` to the channel and tells the client. Returns false if
    /// the channel does not exist.
    pub fn join_channel(&self, session: &Session, name: &str) -> bool {
        let Some(channel) = self.channel(name) else {
            return false;
        };
        let (display, info) = {
            let mut ch = channel.lock();
            ch.members.insert((session.id(), session.kind));
            let info = packets::channel_info(ch.display_name(), &ch.topic, ch.user_count());
            (ch.display_name().to_owned(), (!ch.instance).then_some(info))
        };
        session.state.lock().channels.insert(name.to_owned());
        session.enqueue(&packets::channel_join_success(&display));
        if let Some(info) = info {
            self.broadcast_stable(&info, None);
        }
        true
    }

    pub fn leave_channel(&self, session: &Session, name: &str, kick: bool) {
        let Some(channel) = self.channel(name) else {
            return;
        };
        let (display, info) = {
            let mut ch = channel.lock();
            ch.members.remove(&(session.id(), session.kind));
            (ch.display_name().to_owned(), (!ch.instance).then(|| packets::channel_info(ch.display_name(), &ch.topic, ch.user_count())))
        };
        session.state.lock().channels.remove(name);
        if kick {
            session.enqueue(&packets::channel_kick(&display));
        }
        if let Some(info) = info {
            self.broadcast_stable(&info, None);
        }
    }

    /// Sends a public message to every member except the sender's own client.
    /// `msg_id` is the stored message id (lazer needs it).
    pub fn send_to_channel(
        &self,
        app: &crate::state::AppState,
        name: &str,
        sender: &Identity,
        sender_kind: Option<ClientKind>,
        text: &str,
        msg_id: i64,
    ) -> bool {
        let Some(channel) = self.channel(name) else {
            return false;
        };
        let (display, channel_id, members, bots) = {
            let ch = channel.lock();
            (
                ch.display_name().to_owned(),
                ch.id,
                ch.members.iter().copied().collect::<Vec<_>>(),
                ch.bots.iter().copied().collect::<Vec<_>>(),
            )
        };
        let packet = packets::send_message(&Message {
            sender: sender.username.clone(),
            text: text.to_owned(),
            recipient: display,
            sender_id: sender.id,
        });
        for (user_id, kind) in members {
            if user_id == sender.id && Some(kind) == sender_kind {
                continue;
            }
            match kind {
                ClientKind::Stable => {
                    if let Some(s) = self.stable(user_id) {
                        s.enqueue(&packet);
                    }
                }
                ClientKind::Lazer => {
                    if let Some(s) = self.lazer(user_id) {
                        s.send_lazer_event(crate::lazer::chat::message_event(&app.config, msg_id, channel_id, sender, text));
                    }
                }
            }
        }
        let recipients = bots.into_iter().filter(|&id| id != sender.id).filter_map(|id| app.bots.get(id));
        let mut message = None;
        for bot in recipients {
            let message = message.get_or_insert_with(|| Arc::new(crate::bots::Message::new(msg_id, sender, Some(name), None, text)));
            bot.push(message.clone());
        }
        true
    }
}
