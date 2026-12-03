//! Metadata hub: user presence (shared with stable users) and the no-op
//! beatmap update / daily challenge feeds.

use std::sync::Arc;

use anyhow::Result;
use dashmap::DashMap;
use shrine_bancho::types::action;

use super::msgpack::Writer;
use super::{Conn, Hub, Invocation};
use crate::state::AppState;

/// UserStatus values.
const STATUS_OFFLINE: i64 = 0;
const STATUS_ONLINE: i64 = 2;

#[derive(Default, Clone)]
pub struct ConnPresence {
    /// Raw MessagePack `UserActivity?` union value.
    activity: Option<Vec<u8>>,
    status: Option<i64>,
    watching: bool,
}

#[derive(Default)]
pub struct MetadataState {
    presence: DashMap<String, ConnPresence>,
}

/// A user's presence as `UserPresence?` MessagePack, or `None` when they
/// should appear offline.
fn encode_presence(app: &AppState, user_id: i32) -> Option<Vec<u8>> {
    let mut w = Writer::new();
    if app.bots.is_bot(user_id) {
        w.array(2).nil().int(STATUS_ONLINE);
        return Some(w.buf);
    }
    // A lazer client's own report wins over its (stale) stable status.
    let lazer = app
        .lazer
        .hubs
        .conns_for_user(Hub::Metadata, user_id)
        .into_iter()
        .find_map(|c| app.lazer.hubs.metadata.presence.get(&c.id).map(|p| p.clone()));
    if let Some(p) = lazer.filter(|_| app.online.stable(user_id).is_none()) {
        let status = p.status.unwrap_or(STATUS_ONLINE);
        if status == STATUS_OFFLINE {
            return None;
        }
        w.array(2);
        match &p.activity {
            Some(raw) => w.raw(raw),
            None => w.nil(),
        };
        w.int(status);
        return Some(w.buf);
    }
    let session = app.online.stable(user_id)?;
    let status = session.state.lock().status.clone();
    w.array(2);
    match status.action {
        action::PLAYING | action::MULTIPLAYING if status.map_id > 0 => {
            // InSoloGame / InMultiplayerGame: [BeatmapID, title, RulesetID, verb]
            let tag = if status.action == action::PLAYING { 12 } else { 23 };
            w.array(2)
                .int(tag)
                .array(4)
                .int(i64::from(status.map_id))
                .str(&status.info_text)
                .int(i64::from(status.mode.min(3)))
                .str("Playing");
        }
        action::EDITING | action::MODDING if status.map_id > 0 => {
            w.array(2).int(41).array(2).int(i64::from(status.map_id)).str(&status.info_text);
        }
        action::LOBBY | action::MULTIPLAYER => {
            w.array(2).int(21).array(0);
        }
        _ => {
            w.nil();
        }
    }
    w.int(STATUS_ONLINE);
    Some(w.buf)
}

fn send_presence(conn: &Conn, target: &str, user_id: i32, presence: Option<&[u8]>) {
    conn.invoke(target, 2, |w| {
        w.int(i64::from(user_id));
        match presence {
            Some(raw) => w.raw(raw),
            None => w.nil(),
        };
    });
}

/// Pushes `user_id`'s current presence to watching lazer clients and friends.
pub fn broadcast(app: &AppState, user_id: i32) {
    let online = app.online.is_online(user_id) || app.bots.is_bot(user_id);
    let presence = online.then(|| encode_presence(app, user_id)).flatten();
    for conn in app.lazer.hubs.conns_of(Hub::Metadata) {
        let watching = app.lazer.hubs.metadata.presence.get(&conn.id).is_some_and(|p| p.watching);
        if watching {
            send_presence(&conn, "UserPresenceUpdated", user_id, presence.as_deref());
        }
        let is_friend = app.online.lazer(conn.user_id).is_some_and(|s| s.state.lock().friends.contains(&user_id));
        if is_friend {
            send_presence(&conn, "FriendPresenceUpdated", user_id, presence.as_deref());
        }
    }
}

pub async fn handle(app: &AppState, conn: &Arc<Conn>, mut inv: Invocation<'_>) -> Result<()> {
    let state = &app.lazer.hubs.metadata;
    match inv.target {
        "UpdateActivity" => {
            let start = inv.args.pos();
            let activity = if inv.args.nil()? {
                None
            } else {
                inv.args.skip()?;
                Some(inv.args.slice(start, inv.args.pos()).to_vec())
            };
            state.presence.entry(conn.id.clone()).or_default().activity = activity;
            conn.complete_void(inv.id);
            broadcast(app, conn.user_id);
        }
        "UpdateStatus" => {
            let status = inv.args.opt_int()?;
            state.presence.entry(conn.id.clone()).or_default().status = status;
            conn.complete_void(inv.id);
            broadcast(app, conn.user_id);
        }
        "BeginWatchingUserPresence" => {
            state.presence.entry(conn.id.clone()).or_default().watching = true;
            conn.complete_void(inv.id);
            for session in app.online.users() {
                if let Some(p) = encode_presence(app, session.id()) {
                    send_presence(conn, "UserPresenceUpdated", session.id(), Some(&p));
                }
            }
            let builtin = crate::users::BOT_ID;
            let bots = app.bots.online();
            let mut presence = Writer::new();
            presence.array(2).nil().int(STATUS_ONLINE);
            for id in std::iter::once(builtin).chain(bots.iter().map(|bot| bot.identity.id)) {
                send_presence(conn, "UserPresenceUpdated", id, Some(&presence.buf));
            }
        }
        "EndWatchingUserPresence" => {
            state.presence.entry(conn.id.clone()).or_default().watching = false;
            conn.complete_void(inv.id);
        }
        "GetChangesSince" => {
            let queue_id = inv.args.int()?;
            // BeatmapUpdates: [BeatmapSetIDs, LastProcessedQueueID]; empty ends the client's loop.
            conn.complete_result(inv.id, |w| {
                w.array(2).array(0).int(queue_id);
            });
        }
        "BeginWatchingMultiplayerRoom" => conn.complete_result(inv.id, |w| {
            w.array(0);
        }),
        "EndWatchingMultiplayerRoom" | "RefreshFriends" => {
            if inv.target == "RefreshFriends"
                && let Some(session) = app.online.lazer(conn.user_id)
            {
                let friends: Vec<(i64,)> =
                    sqlx::query_as("SELECT friend_id FROM friends WHERE user_id = ?").bind(conn.user_id).fetch_all(&app.db).await?;
                session.state.lock().friends = friends.iter().map(|(id,)| *id as i32).collect();
            }
            conn.complete_void(inv.id);
        }
        other => {
            tracing::debug!("unknown metadata method {other}");
            conn.complete_error(inv.id, "Unknown method.");
        }
    }
    Ok(())
}

pub fn disconnected(app: &AppState, conn: &Conn) {
    app.lazer.hubs.metadata.presence.remove(&conn.id);
}
