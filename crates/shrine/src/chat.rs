//! Chat routing shared by stable (bancho packets) and lazer (websocket events).

use std::sync::Arc;

use anyhow::Result;
use shrine_bancho::server as packets;
use shrine_bancho::types::Message;

use crate::online::{ClientKind, Identity, Session, now};
use crate::state::AppState;
use crate::users::{self, BOT_ID};
use crate::{bancho, commands};

pub const MAX_MESSAGE_LEN: usize = 2000;

fn bot_identity() -> Identity {
    Identity { id: BOT_ID, username: "Shrine".into(), country: "XX".into(), client_privileges: 0, is_staff: true, is_bot: true }
}

async fn persist(app: &AppState, sender_id: i32, channel: Option<&str>, target_id: Option<i32>, text: &str, read: bool) -> Result<i64> {
    let is_action = text.starts_with("\x01ACTION");
    Ok(sqlx::query(
        "INSERT INTO messages (sender_id, channel, target_id, content, is_action, created_at, read) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(sender_id)
    .bind(channel)
    .bind(target_id)
    .bind(text)
    .bind(is_action)
    .bind(now())
    .bind(read)
    .execute(&app.db)
    .await?
    .last_insert_rowid())
}

/// Sends a public message. The caller must already be a member of `channel`.
/// Returns the stored message id.
pub async fn send_public(app: &AppState, sender: &Session, channel: &str, text: &str) -> Result<i64> {
    let text = limited(text);
    let id = route_public(app, &sender.identity, Some(sender.kind), channel, text).await?;
    if let Some(reply) = commands::run(app, sender, text).await {
        bot_to_channel(app, channel, &reply).await?;
    }
    Ok(id)
}

fn limited(text: &str) -> &str {
    if text.len() <= MAX_MESSAGE_LEN {
        return text;
    }
    text.char_indices().nth(MAX_MESSAGE_LEN).map_or(text, |(end, _)| &text[..end])
}

pub async fn send_bot_public(app: &AppState, sender: &Identity, channel: &str, text: &str) -> Result<i64> {
    route_public(app, sender, None, channel, limited(text)).await
}

async fn route_public(app: &AppState, sender: &Identity, kind: Option<ClientKind>, channel: &str, text: &str) -> Result<i64> {
    let id = persist(app, sender.id, Some(channel), None, text, true).await?;
    app.online.send_to_channel(app, channel, sender, kind, text, id);
    Ok(id)
}

/// The bot speaks in a channel, to every member including the command's author.
pub async fn bot_to_channel(app: &AppState, channel: &str, text: &str) -> Result<()> {
    route_public(app, &bot_identity(), None, channel, text).await?;
    Ok(())
}

/// Sends a private message from `sender` to the user named/identified by `target`.
/// Returns the stored message id, or `None` if the target does not exist.
pub async fn send_private(app: &AppState, sender: &Arc<Session>, target: users::User, text: &str) -> Result<Option<i64>> {
    let target_id = target.id32();
    if target_id == BOT_ID {
        let text = limited(text);
        let id = persist(app, sender.id(), None, Some(BOT_ID), text, true).await?;
        if let Some(reply) = commands::run(app, sender, text).await {
            bot_to_user(app, sender.id(), &reply).await?;
        }
        return Ok(Some(id));
    }
    send_private_from(app, &sender.identity, Some(sender), target, text).await
}

pub async fn send_bot_private(app: &AppState, sender: &Identity, target: users::User, text: &str) -> Result<Option<i64>> {
    send_private_from(app, sender, None, target, text).await
}

async fn send_private_from(
    app: &AppState,
    sender: &Identity,
    session: Option<&Session>,
    target: users::User,
    text: &str,
) -> Result<Option<i64>> {
    let target_id = target.id32();
    let bot = if target.is_bot {
        let Some(bot) = app.bots.get(target_id) else { return Ok(None) };
        Some(bot)
    } else {
        None
    };
    let text = limited(text);
    let notify_blocked = || {
        if let Some(s) = session {
            s.enqueue(&packets::user_dm_blocked(&target.username));
        }
    };
    let blocked: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM lazer_blocks WHERE user_id=? AND target_id=?)")
        .bind(target_id)
        .bind(sender.id)
        .fetch_one(&app.db)
        .await?;
    if blocked {
        notify_blocked();
        return Ok(None);
    }
    let friends_only: bool = sqlx::query_scalar("SELECT pm_friends_only FROM lazer_options WHERE user_id=?")
        .bind(target_id)
        .fetch_optional(&app.db)
        .await?
        .unwrap_or(false);
    if friends_only && !sender.is_staff {
        let friend: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM friends WHERE user_id=? AND friend_id=?)")
            .bind(target_id)
            .bind(sender.id)
            .fetch_one(&app.db)
            .await?;
        if !friend {
            notify_blocked();
            return Ok(None);
        }
    }

    let stable = app.online.stable(target_id);
    let lazer = app.online.lazer(target_id);
    if let Some(t) = stable.as_ref().or(lazer.as_ref()) {
        let (blocks, is_friend, away) = {
            let st = t.state.lock();
            (st.block_non_friend_pms, st.friends.contains(&sender.id), st.away_message.clone())
        };
        if blocks && !is_friend && !sender.is_staff {
            notify_blocked();
            return Ok(None);
        }
        if let (Some(s), Some(away)) = (session, away) {
            // Auto-reply only to stable senders; lazer has no equivalent UI.
            s.enqueue(&packets::send_message(&Message {
                sender: target.username.clone(),
                text: away,
                recipient: sender.username.clone(),
                sender_id: target_id,
            }));
        }
    }
    let delivered = stable.is_some() || lazer.is_some() || bot.is_some();
    let id = persist(app, sender.id, None, Some(target_id), text, delivered).await?;
    if let Some(s) = &stable {
        s.enqueue(&packets::send_message(&Message {
            sender: sender.username.clone(),
            text: text.to_owned(),
            recipient: target.username.clone(),
            sender_id: sender.id,
        }));
    }
    if let Some(l) = &lazer {
        crate::lazer::chat::deliver_private(app, l, sender, id, text);
    }
    if let Some(bot) = bot {
        bot.push(Arc::new(crate::bots::Message::new(id, sender, None, Some(target_id), text)));
    }
    // Echo to the sender's other client so both show the conversation.
    if session.is_some_and(|s| s.kind == ClientKind::Stable)
        && let Some(other) = app.online.lazer(sender.id)
    {
        crate::lazer::chat::deliver_private_echo(app, &other, target_id, id, text);
    }
    Ok(Some(id))
}

/// A private message from the bot to every client of `user_id`.
pub async fn bot_to_user(app: &AppState, user_id: i32, text: &str) -> Result<()> {
    let delivered = app.online.is_online(user_id);
    let id = persist(app, BOT_ID, None, Some(user_id), text, delivered).await?;
    if let Some(s) = app.online.stable(user_id) {
        s.enqueue(&bancho::bot_message(&s.identity.username, text));
    }
    if let Some(l) = app.online.lazer(user_id) {
        crate::lazer::chat::deliver_private(app, &l, &bot_identity(), id, text);
    }
    Ok(())
}

/// Delivers private messages received while offline to a stable session.
pub async fn deliver_offline_messages(app: &AppState, session: &Session) -> Result<()> {
    let rows: Vec<(i64, i64, String, String)> = sqlx::query_as(
        "SELECT m.id, m.sender_id, u.username, m.content FROM messages m JOIN users u ON u.id = m.sender_id
         WHERE m.target_id = ? AND m.read = 0 ORDER BY m.id",
    )
    .bind(session.id())
    .fetch_all(&app.db)
    .await?;
    for (_, sender_id, sender, content) in &rows {
        session.enqueue(&packets::send_message(&Message {
            sender: sender.clone(),
            text: content.clone(),
            recipient: session.identity.username.clone(),
            sender_id: *sender_id as i32,
        }));
    }
    if let Some((last, ..)) = rows.last() {
        sqlx::query("UPDATE messages SET read = 1 WHERE target_id = ? AND id <= ?").bind(session.id()).bind(last).execute(&app.db).await?;
    }
    Ok(())
}
