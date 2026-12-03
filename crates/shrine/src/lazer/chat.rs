//! lazer chat: REST endpoints plus the notifications WebSocket that carries
//! realtime chat events. Messages are shared with stable through `crate::chat`.

use std::sync::Arc;

use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::auth::BearerUser;
use super::json as j;
use crate::config::Config;
use crate::fastjson::Json;
use crate::online::{Identity, Session};
use crate::state::AppState;
use crate::users;
use crate::web::base_url;
use crate::web::form::FormFields;

const MESSAGE_LIMIT: usize = 1000;
/// PM channel ids are allocated above this so they never collide with public ones.
const PM_CHANNEL_BASE: i64 = 100_000;

fn internal(e: anyhow::Error) -> Response {
    tracing::error!("lazer chat failed: {e:#}");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Internal server error."}))).into_response()
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, Json(json!({"error": "Channel not found."}))).into_response()
}

/// Stable marks /me actions with CTCP ACTION; lazer has an `is_action` flag.
fn split_action(text: &str) -> (bool, &str) {
    match text.strip_prefix("\x01ACTION ") {
        Some(rest) => (true, rest.trim_end_matches('\x01')),
        None => (false, text),
    }
}

pub fn pm_channel_id(app: &AppState, a: i32, b: i32) -> i64 {
    let key = (a.min(b), a.max(b));
    if let Some(id) = app.lazer.pm_channels.get(&key) {
        return *id;
    }
    let id = PM_CHANNEL_BASE + app.lazer.next_pm_channel.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    app.lazer.pm_channels.insert(key, id);
    app.lazer.pm_channels_rev.insert(id, key);
    id
}

/// The other participant of a PM channel, from `me`'s point of view.
fn pm_partner(app: &AppState, channel_id: i64, me: i32) -> Option<i32> {
    let (a, b) = *app.lazer.pm_channels_rev.get(&channel_id)?;
    if a == me {
        Some(b)
    } else if b == me {
        Some(a)
    } else {
        None
    }
}

pub fn message_json(config: &Config, msg_id: i64, channel_id: i64, sender: &Identity, text: &str, timestamp: i64) -> Value {
    let (is_action, content) = split_action(text);
    json!({
        "message_id": msg_id,
        "channel_id": channel_id,
        "is_action": is_action,
        "timestamp": j::iso(timestamp),
        "content": content,
        "sender_id": sender.id,
        "sender": sender_json(config, sender),
    })
}

fn sender_json(config: &Config, sender: &Identity) -> Value {
    json!({
        "id": sender.id,
        "username": sender.username,
        "country_code": sender.country,
        "avatar_url": j::avatar_url(config, sender.id.into()),
        "is_bot": sender.is_bot,
    })
}

/// `chat.message.new` for one message.
pub fn message_event(config: &Config, msg_id: i64, channel_id: i64, sender: &Identity, text: &str) -> Value {
    let mut message = message_json(config, msg_id, channel_id, sender, text, crate::online::now());
    message.as_object_mut().map(|m| m.remove("sender"));
    json!({"event": "chat.message.new", "data": {"messages": [message], "users": [sender_json(config, sender)]}})
}

pub fn deliver_private(app: &AppState, to: &Session, sender: &Identity, msg_id: i64, text: &str) {
    let channel = pm_channel_id(app, sender.id, to.id());
    to.send_lazer_event(message_event(&app.config, msg_id, channel, sender, text));
}

/// Shows a PM the user sent from stable in their lazer client too.
pub fn deliver_private_echo(app: &AppState, own: &Session, target_id: i32, msg_id: i64, text: &str) {
    let channel = pm_channel_id(app, own.id(), target_id);
    own.send_lazer_event(message_event(&app.config, msg_id, channel, &own.identity, text));
}

fn public_channel_json(ch: &crate::online::Channel, last_message_id: i64) -> Value {
    json!({
        "channel_id": ch.id,
        "name": ch.name,
        "description": ch.topic,
        "type": "PUBLIC",
        "users": [],
        "last_message_id": last_message_id,
        "active_user_count": ch.user_count(),
        "message_length_limit": MESSAGE_LIMIT,
    })
}

fn pm_channel_json(config: &Config, channel_id: i64, partner: &users::User) -> Value {
    json!({
        "channel_id": channel_id,
        "name": partner.username,
        "description": "",
        "type": "PM",
        "users": [partner.id],
        "last_message_id": 0,
        "message_length_limit": MESSAGE_LIMIT,
        "icon": j::avatar_url(config, partner.id),
    })
}

async fn last_message_id(app: &AppState, channel: &str) -> i64 {
    sqlx::query_as::<_, (Option<i64>,)>("SELECT MAX(id) FROM messages WHERE channel = ?")
        .bind(channel)
        .fetch_one(&app.db)
        .await
        .ok()
        .and_then(|r| r.0)
        .unwrap_or(0)
}

pub async fn list_channels(State(app): State<AppState>, _user: BearerUser) -> Response {
    let channels: Vec<_> = app.online.channels.iter().map(|c| c.clone()).collect();
    let mut out = Vec::new();
    for ch in channels {
        let (instance, name) = {
            let c = ch.lock();
            (c.instance, c.name.clone())
        };
        if !instance {
            let last = last_message_id(&app, &name).await;
            out.push(public_channel_json(&ch.lock(), last));
        }
    }
    Json(out).into_response()
}

pub async fn get_channel(State(app): State<AppState>, user: BearerUser, Path(id): Path<i64>) -> Response {
    if let Some(partner_id) = pm_partner(&app, id, user.id) {
        let Ok(Some(partner)) = users::by_id(&app.db, i64::from(partner_id)).await else { return not_found() };
        let mut user = j::compact_user(&app, partner.id, &partner.username, &partner.country);
        user["is_bot"] = json!(partner.is_bot);
        let users = vec![user];
        return Json(json!({"channel": pm_channel_json(&app.config, id, &partner), "users": users})).into_response();
    }
    let Some(ch) = app.online.channel_by_id(id) else { return not_found() };
    let name = ch.lock().name.clone();
    let last = last_message_id(&app, &name).await;
    let channel = public_channel_json(&ch.lock(), last);
    Json(json!({"channel": channel, "users": []})).into_response()
}

pub async fn join_channel(State(app): State<AppState>, user: BearerUser, Path((id, _uid)): Path<(i64, i64)>) -> Response {
    if pm_partner(&app, id, user.id).is_some() {
        return StatusCode::NO_CONTENT.into_response();
    }
    let Some(ch) = app.online.channel_by_id(id) else { return not_found() };
    let (name, instance) = {
        let c = ch.lock();
        (c.name.clone(), c.instance)
    };
    if instance {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "This channel cannot be joined."}))).into_response();
    }
    let session = match super::session::get_or_create(&app, user.id).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    app.online.join_channel(&session, &name);
    let last = last_message_id(&app, &name).await;
    let channel = public_channel_json(&ch.lock(), last);
    Json(channel).into_response()
}

pub async fn leave_channel(State(app): State<AppState>, user: BearerUser, Path((id, _uid)): Path<(i64, i64)>) -> Response {
    if let (Some(ch), Some(session)) = (app.online.channel_by_id(id), app.online.lazer(user.id)) {
        let name = ch.lock().name.clone();
        app.online.leave_channel(&session, &name, false);
    }
    StatusCode::NO_CONTENT.into_response()
}

type MessageRow = (i64, i64, String, String, bool, String, i64);

fn rows_to_json(config: &Config, rows: Vec<MessageRow>, channel_id: i64) -> Vec<Value> {
    rows.into_iter()
        .rev()
        .map(|(id, sender_id, username, country, is_bot, content, ts)| {
            let sender = Identity { id: sender_id as i32, username, country, client_privileges: 0, is_staff: false, is_bot };
            message_json(config, id, channel_id, &sender, &content, ts)
        })
        .collect()
}

async fn history(app: &AppState, me: i32, channel_id: i64) -> anyhow::Result<Option<Vec<Value>>> {
    let rows: Vec<MessageRow> = if let Some(partner) = pm_partner(app, channel_id, me) {
        sqlx::query_as(
            "SELECT m.id, m.sender_id, u.username, u.country, u.is_bot, m.content, m.created_at FROM messages m JOIN users u ON u.id = m.sender_id
             WHERE m.channel IS NULL AND ((m.sender_id = ? AND m.target_id = ?) OR (m.sender_id = ? AND m.target_id = ?))
             ORDER BY m.id DESC LIMIT 50",
        )
        .bind(me)
        .bind(partner)
        .bind(partner)
        .bind(me)
        .fetch_all(&app.db)
        .await?
    } else if let Some(ch) = app.online.channel_by_id(channel_id) {
        let name = ch.lock().name.clone();
        sqlx::query_as(
            "SELECT m.id, m.sender_id, u.username, u.country, u.is_bot, m.content, m.created_at FROM messages m JOIN users u ON u.id = m.sender_id
             WHERE m.channel = ? ORDER BY m.id DESC LIMIT 50",
        )
        .bind(name)
        .fetch_all(&app.db)
        .await?
    } else {
        return Ok(None);
    };
    Ok(Some(rows_to_json(&app.config, rows, channel_id)))
}

pub async fn get_messages(State(app): State<AppState>, user: BearerUser, Path(id): Path<i64>) -> Response {
    match history(&app, user.id, id).await {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => not_found(),
        Err(e) => internal(e),
    }
}

fn form_message(form: &FormFields) -> Option<String> {
    let text = form.text("message")?.trim();
    if text.is_empty() {
        return None;
    }
    let is_action = matches!(form.text("is_action"), Some("true" | "1"));
    Some(if is_action { format!("\x01ACTION {text}\x01") } else { text.to_owned() })
}

async fn post_to(app: &AppState, session: &Arc<Session>, channel_id: i64, text: &str) -> anyhow::Result<Option<i64>> {
    if session.state.lock().silence_end > crate::online::now() {
        return Ok(None);
    }
    if let Some(partner) = pm_partner(app, channel_id, session.id()) {
        let Some(target) = users::by_id(&app.db, i64::from(partner)).await? else { return Ok(None) };
        return crate::chat::send_private(app, session, target, text).await;
    }
    let Some(ch) = app.online.channel_by_id(channel_id) else { return Ok(None) };
    let name = ch.lock().name.clone();
    if !session.state.lock().channels.contains(&name) {
        app.online.join_channel(session, &name);
    }
    crate::chat::send_public(app, session, &name, text).await.map(Some)
}

pub async fn post_message(State(app): State<AppState>, user: BearerUser, Path(id): Path<i64>, form: FormFields) -> Response {
    let Some(text) = form_message(&form) else {
        return (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"error": "Message is empty."}))).into_response();
    };
    let session = match super::session::get_or_create(&app, user.id).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    match post_to(&app, &session, id, &text).await {
        Ok(Some(msg_id)) => {
            let mut v = message_json(&app.config, msg_id, id, &session.identity, &text, crate::online::now());
            v["uuid"] = json!(form.text("uuid"));
            Json(v).into_response()
        }
        Ok(None) => (StatusCode::FORBIDDEN, Json(json!({"error": "You cannot send messages here."}))).into_response(),
        Err(e) => internal(e),
    }
}

pub async fn new_pm(State(app): State<AppState>, user: BearerUser, form: FormFields) -> Response {
    let Some(target_id) = form.text("target_id").and_then(|t| t.parse::<i32>().ok()) else {
        return (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"error": "Missing target."}))).into_response();
    };
    let Some(text) = form_message(&form) else {
        return (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"error": "Message is empty."}))).into_response();
    };
    let session = match super::session::get_or_create(&app, user.id).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let channel_id = pm_channel_id(&app, user.id, target_id);
    match post_to(&app, &session, channel_id, &text).await {
        Ok(Some(msg_id)) => {
            let mut msg = message_json(&app.config, msg_id, channel_id, &session.identity, &text, crate::online::now());
            msg["uuid"] = json!(form.text("uuid"));
            Json(json!({"new_channel_id": channel_id, "message": msg})).into_response()
        }
        Ok(None) => (StatusCode::FORBIDDEN, Json(json!({"error": "You cannot message this user."}))).into_response(),
        Err(e) => internal(e),
    }
}

pub async fn create_channel(State(app): State<AppState>, user: BearerUser, form: FormFields) -> Response {
    let Some(target_id) = form.text("target_id").and_then(|t| t.parse::<i32>().ok()) else {
        return (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"error": "Only PM channels can be created."}))).into_response();
    };
    let channel_id = pm_channel_id(&app, user.id, target_id);
    match history(&app, user.id, channel_id).await {
        Ok(messages) => Json(json!({"channel_id": channel_id, "recent_messages": messages.unwrap_or_default()})).into_response(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
pub struct UpdatesQuery {
    #[serde(default)]
    since: i64,
}

pub async fn updates(State(app): State<AppState>, user: BearerUser, Query(q): Query<UpdatesQuery>) -> Response {
    let session = match super::session::get_or_create(&app, user.id).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let joined: Vec<String> = session.state.lock().channels.iter().cloned().collect();
    let mut presence = Vec::new();
    for name in &joined {
        if let Some(ch) = app.online.channel(name) {
            let last = last_message_id(&app, name).await;
            let c = ch.lock();
            if !c.instance {
                presence.push(public_channel_json(&c, last));
            }
        }
    }
    // Unread PMs (e.g. received while offline) open their channels.
    let rows: Vec<MessageRow> = sqlx::query_as(
        "SELECT m.id, m.sender_id, u.username, u.country, u.is_bot, m.content, m.created_at FROM messages m JOIN users u ON u.id = m.sender_id
         WHERE m.target_id = ? AND m.channel IS NULL AND m.id > ? AND m.read = 0 ORDER BY m.id LIMIT 100",
    )
    .bind(user.id)
    .bind(q.since)
    .fetch_all(&app.db)
    .await
    .unwrap_or_default();
    let mut messages = Vec::new();
    for (id, sender_id, username, country, is_bot, content, ts) in rows {
        let channel = pm_channel_id(&app, user.id, sender_id as i32);
        if !presence.iter().any(|p| p["channel_id"] == channel)
            && let Ok(Some(partner)) = users::by_id(&app.db, sender_id).await
        {
            presence.push(pm_channel_json(&app.config, channel, &partner));
        }
        let sender = Identity { id: sender_id as i32, username, country, client_privileges: 0, is_staff: false, is_bot };
        messages.push(message_json(&app.config, id, channel, &sender, &content, ts));
    }
    Json(json!({"presence": presence, "messages": messages, "silences": []})).into_response()
}

pub async fn ack(State(app): State<AppState>, user: BearerUser) -> Json<Value> {
    // lazer has now seen everything addressed to it.
    let _ = sqlx::query("UPDATE messages SET read = 1 WHERE target_id = ? AND read = 0").bind(user.id).execute(&app.db).await;
    Json(json!({"silences": []}))
}

pub async fn mark_read() -> StatusCode {
    StatusCode::NO_CONTENT
}

pub async fn notifications(State(app): State<AppState>, _user: BearerUser) -> Json<Value> {
    // The socket lives on the same host/port the client used for the API.
    let endpoint = format!("{}/notifications", base_url(&app.config)).replacen("http", "ws", 1);
    Json(json!({"has_more": false, "notifications": [], "notification_endpoint": endpoint}))
}

pub async fn socket(State(app): State<AppState>, user: BearerUser, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| run_socket(app, user, socket))
}

async fn run_socket(app: AppState, user: BearerUser, socket: WebSocket) {
    let session = match super::session::get_or_create(&app, user.id).await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("notification socket session failed: {e:#}");
            return;
        }
    };
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    *session.lazer_events.lock() = Some(tx.clone());
    let (mut sink, mut stream) = socket.split();
    let writer = tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            if sink.send(WsMessage::Text(event.to_string().into())).await.is_err() {
                break;
            }
        }
    });
    while let Some(Ok(msg)) = stream.next().await {
        match msg {
            WsMessage::Text(text) => {
                let event: Value = serde_json::from_str(&text).unwrap_or_default();
                tracing::debug!(user = %user.username, event = %event["event"], "notification socket event");
            }
            WsMessage::Close(_) => break,
            _ => {}
        }
    }
    writer.abort();
    let mut slot = session.lazer_events.lock();
    if slot.as_ref().is_some_and(|s| s.same_channel(&tx)) {
        *slot = None;
    }
}
