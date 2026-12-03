use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use parking_lot::Mutex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{Sqlite, SqlitePool, Transaction};
use tokio::sync::Notify;

use crate::crypto::random_token;
use crate::online::{Identity, now};
use crate::state::AppState;
use crate::users::{self, BOT_ID};

type TokenHash = [u8; 32];
const INBOX_CAPACITY: usize = 128;
const REQUEST_BURST: f64 = 12.0;
const REQUESTS_PER_SECOND: f64 = 2.0;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("No active bot with that name.")]
    NotFound,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub fn hash(token: &str) -> TokenHash {
    Sha256::digest(token.as_bytes()).into()
}

type BotRow = (i64, String, Option<String>);

pub async fn list(db: &SqlitePool) -> sqlx::Result<Vec<BotRow>> {
    sqlx::query_as(
        "SELECT u.id, u.username, owner.username FROM bot_tokens t JOIN users u ON u.id = t.bot_id
         LEFT JOIN users owner ON owner.id = t.owner_id ORDER BY u.username COLLATE NOCASE, u.id",
    )
    .fetch_all(db)
    .await
}

pub async fn create(tx: &mut Transaction<'_, Sqlite>, name: &str, owner: Option<&str>) -> Result<(i64, String), Error> {
    let name = name.trim();
    users::validate_username(name).map_err(Error::Invalid)?;
    let id: Option<i64> = sqlx::query_scalar(
        "INSERT INTO users (username, username_safe, email, password_hash, created_at, last_seen, is_bot)
         VALUES (?, ?, ?, '*', ?, 0, 1) ON CONFLICT(username_safe) DO NOTHING RETURNING id",
    )
    .bind(name)
    .bind(users::safe_name(name))
    .bind(format!("{}@bots.shrine.invalid", random_token(16)))
    .bind(now())
    .fetch_optional(&mut **tx)
    .await?;
    let id = id.ok_or(Error::Invalid("Username is already taken."))?;
    let owner_id: Option<i64> = if let Some(owner) = owner {
        Some(
            sqlx::query_scalar("SELECT id FROM users WHERE username_safe = ? AND NOT is_bot")
                .bind(users::safe_name(owner))
                .fetch_optional(&mut **tx)
                .await?
                .ok_or(Error::Invalid("Choose a player account as the owner."))?,
        )
    } else {
        None
    };
    let token = random_token(32);
    sqlx::query("INSERT INTO bot_tokens (bot_id, owner_id, token_hash) VALUES (?, ?, ?)")
        .bind(id)
        .bind(owner_id)
        .bind(hash(&token).as_slice())
        .execute(&mut **tx)
        .await?;
    Ok((id, token))
}

pub async fn rotate(tx: &mut Transaction<'_, Sqlite>, name: &str) -> Result<(i64, String), Error> {
    let token = random_token(32);
    let id: Option<i64> = sqlx::query_scalar(
        "UPDATE bot_tokens SET token_hash = ? WHERE bot_id = (SELECT id FROM users WHERE username_safe = ?) RETURNING bot_id",
    )
    .bind(hash(&token).as_slice())
    .bind(users::safe_name(name))
    .fetch_optional(&mut **tx)
    .await?;
    Ok((id.ok_or(Error::NotFound)?, token))
}

pub async fn remove(tx: &mut Transaction<'_, Sqlite>, name: &str) -> Result<i64, Error> {
    // Preserve historical sender identities and do not let a player impersonate a retired bot.
    sqlx::query_scalar("DELETE FROM bot_tokens WHERE bot_id = (SELECT id FROM users WHERE username_safe = ?) RETURNING bot_id")
        .bind(users::safe_name(name))
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)
}

#[derive(Serialize)]
pub struct Message {
    pub message_id: i64,
    pub sender_id: i32,
    pub sender: String,
    pub channel: Option<String>,
    pub target_id: Option<i32>,
    pub text: String,
}

impl Message {
    pub fn new(id: i64, sender: &Identity, channel: Option<&str>, target_id: Option<i32>, text: &str) -> Self {
        Self {
            message_id: id,
            sender_id: sender.id,
            sender: sender.username.clone(),
            channel: channel.map(str::to_owned),
            target_id,
            text: text.to_owned(),
        }
    }
}

#[derive(Serialize)]
pub struct Batch {
    #[serde(skip_serializing_if = "is_zero")]
    pub dropped: u64,
    pub messages: Vec<Arc<Message>>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Default)]
struct Inbox {
    dropped: u64,
    messages: VecDeque<Arc<Message>>,
}

struct Bucket {
    last: Instant,
    available: f64,
}

pub struct Bot {
    pub identity: Identity,
    token_hash: Mutex<Vec<u8>>,
    inbox: Mutex<Inbox>,
    bucket: Mutex<Bucket>,
    pub changed: Notify,
    pub poll: tokio::sync::Mutex<()>,
}

impl Bot {
    fn new(id: i32, username: String, token_hash: Vec<u8>) -> Self {
        use shrine_bancho::types::client_privileges as cp;
        Self {
            identity: Identity { id, username, country: "XX".into(), client_privileges: cp::PLAYER, is_staff: false, is_bot: true },
            token_hash: Mutex::new(token_hash),
            inbox: Mutex::default(),
            bucket: Mutex::new(Bucket { last: Instant::now(), available: REQUEST_BURST }),
            changed: Notify::new(),
            poll: tokio::sync::Mutex::new(()),
        }
    }

    pub fn allow_request(&self) -> bool {
        let mut bucket = self.bucket.lock();
        let now = Instant::now();
        bucket.available = (bucket.available + now.duration_since(bucket.last).as_secs_f64() * REQUESTS_PER_SECOND).min(REQUEST_BURST);
        bucket.last = now;
        if bucket.available < 1.0 {
            return false;
        }
        bucket.available -= 1.0;
        true
    }

    pub fn push(&self, msg: Arc<Message>) {
        let mut inbox = self.inbox.lock();
        if inbox.messages.len() == INBOX_CAPACITY {
            inbox.messages.pop_front();
            inbox.dropped = inbox.dropped.saturating_add(1);
        }
        inbox.messages.push_back(msg);
        drop(inbox);
        self.changed.notify_one();
    }

    pub fn drain(&self, prefix: Option<&str>) -> Batch {
        let mut inbox = self.inbox.lock();
        let dropped = std::mem::take(&mut inbox.dropped);
        let messages = inbox.messages.drain(..).filter(|m| prefix.is_none_or(|p| m.text.starts_with(p))).collect();
        Batch { dropped, messages }
    }
}

#[derive(Default)]
pub struct BotChat {
    active: DashMap<i32, Arc<Bot>>,
    refresh: tokio::sync::Mutex<()>,
}

impl BotChat {
    pub fn get(&self, id: i32) -> Option<Arc<Bot>> {
        self.active.get(&id).map(|entry| entry.clone())
    }

    pub fn is_bot(&self, id: i32) -> bool {
        id == BOT_ID || self.active.contains_key(&id)
    }

    pub fn online(&self) -> Vec<Arc<Bot>> {
        self.active.iter().map(|entry| entry.clone()).collect()
    }

    pub async fn authenticate(app: &AppState, hash: &TokenHash) -> sqlx::Result<Option<Arc<Bot>>> {
        let id: Option<i32> =
            sqlx::query_scalar("SELECT bot_id FROM bot_tokens WHERE token_hash = ?").bind(hash.as_slice()).fetch_optional(&app.db).await?;
        let Some(id) = id else { return Ok(None) };
        if let Some(bot) = app.bots.get(id).filter(|bot| bot.token_hash.lock().as_slice() == hash) {
            return Ok(Some(bot));
        }
        Self::refresh(app).await?;
        Ok(app.bots.get(id).filter(|bot| bot.token_hash.lock().as_slice() == hash))
    }

    pub async fn refresh(app: &AppState) -> sqlx::Result<()> {
        let _refresh = app.bots.refresh.lock().await;
        let rows: Vec<(i32, String, Vec<u8>)> =
            sqlx::query_as("SELECT u.id, u.username, t.token_hash FROM bot_tokens t JOIN users u ON u.id = t.bot_id")
                .fetch_all(&app.db)
                .await?;
        let mut rows: HashMap<_, _> = rows.into_iter().map(|(id, name, hash)| (id, (name, hash))).collect();
        for bot in app.bots.online() {
            let id = bot.identity.id;
            if let Some((_, hash)) = rows.remove(&id) {
                let mut old = bot.token_hash.lock();
                if *old != hash {
                    *old = hash;
                    bot.changed.notify_one();
                }
            } else {
                app.bots.active.remove(&id);
                for channel in app.online.channels.iter() {
                    channel.lock().bots.remove(&id);
                }
                bot.changed.notify_one();
                app.online.broadcast_stable(&shrine_bancho::server::user_logout(id), None);
                crate::lazer::presence::user_offline(app, id);
            }
        }
        for (id, (username, hash)) in rows {
            let bot = Arc::new(Bot::new(id, username, hash));
            app.bots.active.insert(id, bot.clone());
            app.online.broadcast_stable(&crate::bancho::bot_presence_packets(id, &bot.identity.username), None);
            crate::lazer::presence::user_online(app, id);
        }
        Ok(())
    }
}

pub async fn refresh_loop(app: AppState) {
    let mut interval = tokio::time::interval(Duration::from_secs(2));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        if let Err(e) = BotChat::refresh(&app).await {
            tracing::warn!("refreshing bot presence: {e}");
        }
    }
}
