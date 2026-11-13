//! lazer clients as online sessions, so stable users and chat see them.
//!
//! A lazer user is "online" while its metadata hub connection is open (lazer
//! keeps it connected whenever it is logged in). REST-only use creates a
//! session too, which is reaped after inactivity.

use std::sync::Arc;

use anyhow::Result;
use shrine_bancho::server as packets;

use super::auth::BearerUser;
use crate::online::{ClientKind, Identity, Session, SessionState, now};
use crate::state::AppState;
use crate::{scoring, users};

pub async fn get_or_create(app: &AppState, user_id: i32) -> Result<Arc<Session>> {
    if let Some(s) = app.online.lazer(user_id) {
        return Ok(s);
    }
    let user = users::by_id(&app.db, i64::from(user_id)).await?.ok_or_else(|| anyhow::anyhow!("user {user_id} vanished"))?;
    let friends: Vec<(i64,)> = sqlx::query_as("SELECT friend_id FROM friends WHERE user_id = ?").bind(user.id).fetch_all(&app.db).await?;
    let mut state = SessionState {
        friends: friends.iter().map(|(id,)| *id as i32).collect(),
        stats: scoring::load_stats(&app.db, user.id).await?,
        silence_end: user.silence_end,
        block_non_friend_pms: sqlx::query_scalar("SELECT pm_friends_only FROM lazer_options WHERE user_id=?")
            .bind(user.id)
            .fetch_optional(&app.db)
            .await?
            .unwrap_or(false),
        ..SessionState::default()
    };
    state.status.info_text = "on osu!lazer".into();
    let session = Arc::new(Session::new(format!("lazer:{}", uuid::Uuid::new_v4()), ClientKind::Lazer, Identity::from_user(&user), state));
    // Another task may have raced us; keep whichever is registered.
    if let Some(existing) = app.online.lazer(user_id) {
        return Ok(existing);
    }
    app.online.insert(session.clone());
    if app.online.stable(user_id).is_none() {
        app.online.broadcast_stable(&session.presence_and_stats_packets(), Some(user_id));
    }
    tracing::info!(user = %user.username, "lazer session online");
    Ok(session)
}

pub async fn connect(app: &AppState, user: &BearerUser) {
    *app.lazer.connections.entry(user.id).or_insert(0) += 1;
    if let Err(e) = get_or_create(app, user.id).await {
        tracing::error!("creating lazer session failed: {e:#}");
        return;
    }
    super::presence::user_online(app, user.id);
}

pub async fn disconnect(app: &AppState, user_id: i32) {
    let remaining = {
        let mut entry = app.lazer.connections.entry(user_id).or_insert(1);
        *entry = entry.saturating_sub(1);
        *entry
    };
    if remaining == 0 {
        app.lazer.connections.remove(&user_id);
        end(app, user_id).await;
    }
}

async fn end(app: &AppState, user_id: i32) {
    let Some(session) = app.online.lazer(user_id) else { return };
    app.online.remove(&session);
    if app.online.stable(user_id).is_none() {
        app.online.broadcast_stable(&packets::user_logout(user_id), None);
    }
    super::presence::user_offline(app, user_id);
    let _ = sqlx::query("UPDATE users SET last_seen = ? WHERE id = ?").bind(now()).bind(user_id).execute(&app.db).await;
    tracing::info!(user = %session.identity.username, "lazer session offline");
}

/// Removes REST-only sessions that went quiet.
pub async fn reap(app: AppState) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
    loop {
        interval.tick().await;
        for session in app.online.lazer_sessions() {
            let connected = app.lazer.connections.get(&session.id()).is_some_and(|c| *c > 0);
            if !connected && session.last_seen() < now() - 300 {
                end(&app, session.id()).await;
            }
        }
    }
}
