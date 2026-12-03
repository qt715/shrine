//! The stable "c.<domain>" endpoint: login and the packet polling loop.

mod handlers;

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use shrine_bancho::client::{ClientPacket, LoginRequest};
use shrine_bancho::server as packets;
use shrine_bancho::types::{Message, login_reply};
use shrine_bancho::{PROTOCOL_VERSION, split_packets};

use crate::online::{ClientKind, Identity, Session, SessionState, now};
use crate::state::AppState;
use crate::users::{self, BOT_ID};
use crate::{chat, scoring};

pub use handlers::leave_match_and_spectating;

pub async fn handle(State(app): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    match headers.get("osu-token").and_then(|v| v.to_str().ok()) {
        Some(token) => poll(&app, token, &body).await,
        None => login(&app, &body).await,
    }
}

fn reply(token: &str, body: Vec<u8>) -> Response {
    let mut resp = (StatusCode::OK, body).into_response();
    let h = resp.headers_mut();
    h.insert("cho-token", HeaderValue::from_str(token).unwrap_or(HeaderValue::from_static("no")));
    h.insert("cho-protocol", HeaderValue::from(PROTOCOL_VERSION));
    h.insert("content-type", HeaderValue::from_static("text/html; charset=UTF-8"));
    resp
}

fn login_failure(code: i32, message: Option<&str>) -> Response {
    let mut body = Vec::new();
    if let Some(m) = message {
        body.extend(packets::notification(m));
    }
    body.extend(packets::login_reply(code));
    reply("no", body)
}

async fn login(app: &AppState, body: &[u8]) -> Response {
    let Some(req) = std::str::from_utf8(body).ok().and_then(LoginRequest::parse) else {
        return login_failure(login_reply::ERROR, None);
    };
    let user = match app.auth.login(&app.db, &req.username, &req.password_md5).await {
        Ok(Some(user)) => user,
        Ok(None) => {
            return login_failure(
                login_reply::AUTHENTICATION_FAILED,
                Some(&format!("{}: incorrect username or password.", app.config.server.name)),
            );
        }
        Err(e) => {
            tracing::error!("login lookup failed: {e:#}");
            return login_failure(login_reply::ERROR, None);
        }
    };
    if !user.can_login() {
        return login_failure(login_reply::BANNED, Some("Your account is restricted."));
    }
    match start_session(app, &user, &req).await {
        Ok((token, body)) => {
            let ip = crate::web::client_ip().map_or_else(|| "direct".to_owned(), |ip| ip.to_string());
            tracing::info!(user = %user.username, version = %req.osu_version, %ip, "stable login");
            reply(&token, body)
        }
        Err(e) => {
            tracing::error!("starting session for {} failed: {e:#}", user.username);
            login_failure(login_reply::ERROR, None)
        }
    }
}

async fn start_session(app: &AppState, user: &users::User, req: &LoginRequest) -> anyhow::Result<(String, Vec<u8>)> {
    // A second stable client replaces the first.
    if let Some(old) = app.online.stable(user.id32()) {
        old.enqueue(&packets::notification("You logged in from another location."));
        logout(app, &old).await;
    }

    let stats = scoring::load_stats(&app.db, user.id).await?;
    let friends: Vec<(i64,)> = sqlx::query_as("SELECT friend_id FROM friends WHERE user_id = ?").bind(user.id).fetch_all(&app.db).await?;
    let state = SessionState {
        utc_offset: req.utc_offset,
        block_non_friend_pms: req.block_non_friend_pms,
        friends: friends.iter().map(|(id,)| *id as i32).collect(),
        stats,
        silence_end: user.silence_end,
        ..SessionState::default()
    };
    let token = uuid::Uuid::new_v4().to_string();
    let session = Arc::new(Session::new(token.clone(), ClientKind::Stable, Identity::from_user(user), state));

    let mut out = Vec::new();
    out.extend(packets::protocol_version(PROTOCOL_VERSION));
    out.extend(packets::login_reply(user.id32()));
    out.extend(packets::privileges(user.client_privileges()));
    if !app.config.server.welcome_message.is_empty() {
        out.extend(packets::notification(&app.config.server.welcome_message));
    }
    out.extend(packets::silence_end((user.silence_end - now()).max(0) as i32));
    out.extend(packets::friends_list(&session.state.lock().friends.iter().copied().collect::<Vec<_>>()));
    out.extend(packets::main_menu_icon("", ""));
    session.enqueue(&out);

    app.online.insert(session.clone());

    // Channel list, then auto-joins (join_channel enqueues the join packets).
    let mut infos = Vec::new();
    let mut auto = Vec::new();
    for ch in app.online.channels.iter() {
        let ch = ch.lock();
        if ch.instance {
            continue;
        }
        infos.extend(packets::channel_info(ch.display_name(), &ch.topic, ch.user_count()));
        if ch.auto_join {
            auto.push(ch.name.clone());
        }
    }
    session.enqueue(&infos);
    for name in auto {
        app.online.join_channel(&session, &name);
    }
    session.enqueue(&packets::channel_info_end());

    // Our own panel first, then everyone else's, then tell everyone about us.
    session.enqueue(&session.presence_and_stats_packets());
    session.enqueue(&bot_presence_packets(BOT_ID, "Shrine"));
    for bot in app.bots.online() {
        session.enqueue(&bot_presence_packets(bot.identity.id, &bot.identity.username));
    }
    for other in app.online.users() {
        if other.id() != session.id() {
            session.enqueue(&other.presence_and_stats_packets());
        }
    }
    app.online.broadcast_stable(&session.presence_and_stats_packets(), Some(session.id()));
    crate::lazer::presence::user_online(app, session.id());

    chat::deliver_offline_messages(app, &session).await?;
    sqlx::query("UPDATE users SET last_seen = ? WHERE id = ?").bind(now()).bind(user.id).execute(&app.db).await?;
    Ok((token, session.dequeue()))
}

pub fn bot_presence_packets(id: i32, name: &str) -> Vec<u8> {
    let mut out = packets::user_presence(&packets::Presence {
        user_id: id,
        username: name.into(),
        utc_offset: 0,
        country: 0,
        privileges: (shrine_bancho::types::client_privileges::PLAYER | shrine_bancho::types::client_privileges::DEVELOPER) as u8,
        mode: 0,
        longitude: 0.0,
        latitude: 0.0,
        global_rank: 0,
    });
    out.extend(packets::user_stats(&packets::Stats {
        user_id: id,
        action: shrine_bancho::types::action::TESTING,
        info_text: if id == BOT_ID { "the shrine" } else { "chat automation" }.into(),
        map_md5: String::new(),
        mods: 0,
        mode: 0,
        map_id: 0,
        ranked_score: 0,
        accuracy: 0.0,
        playcount: 0,
        total_score: 0,
        global_rank: 0,
        pp: 0,
    }));
    out
}

async fn poll(app: &AppState, token: &str, body: &[u8]) -> Response {
    let Some(session) = app.online.by_token(token) else {
        // Unknown token (server restart or timeout): make the client log in again.
        let mut out = packets::notification("Reconnecting to the shrine...");
        out.extend(packets::restart(0));
        return reply("no", out);
    };
    session.touch();
    for raw in split_packets(body) {
        let raw = match raw {
            Ok(raw) => raw,
            Err(e) => {
                tracing::debug!(user = %session.identity.username, "malformed packet stream: {e}");
                break;
            }
        };
        match ClientPacket::decode(&raw) {
            Ok(Some(packet)) => {
                if let Err(e) = handlers::handle(app, &session, packet).await {
                    tracing::error!(user = %session.identity.username, "packet {} failed: {e:#}", raw.id);
                }
            }
            Ok(None) => tracing::debug!("unknown packet id {}", raw.id),
            Err(e) => tracing::debug!(user = %session.identity.username, "bad packet {}: {e}", raw.id),
        }
    }
    reply(token, session.dequeue())
}

/// Ends a stable session: leaves channels, matches and spectating and tells
/// everyone the user went offline (unless still online on lazer).
pub async fn logout(app: &AppState, session: &Arc<Session>) {
    leave_match_and_spectating(app, session).await;
    let channels: Vec<String> = session.state.lock().channels.iter().cloned().collect();
    app.online.remove(session);
    for name in channels {
        if let Some(ch) = app.online.channel(&name) {
            let ch = ch.lock();
            if !ch.instance {
                app.online.broadcast_stable(&packets::channel_info(ch.display_name(), &ch.topic, ch.user_count()), None);
            }
        }
    }
    if app.online.lazer(session.id()).is_none() {
        app.online.broadcast_stable(&packets::user_logout(session.id()), None);
        crate::lazer::presence::user_offline(app, session.id());
    } else if let Some(lazer) = app.online.lazer(session.id()) {
        // Show the lazer presence again instead of the stale stable status.
        app.online.broadcast_stable(&lazer.presence_and_stats_packets(), None);
    }
    let _ = sqlx::query("UPDATE users SET last_seen = ? WHERE id = ?").bind(now()).bind(session.id()).execute(&app.db).await;
}

/// Drops stable sessions that stopped polling (crashed/closed clients).
pub async fn reap_idle_sessions(app: AppState) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
    loop {
        interval.tick().await;
        let cutoff = now() - 120;
        for session in app.online.stable_sessions() {
            if session.last_seen() < cutoff {
                tracing::info!(user = %session.identity.username, "stable session timed out");
                logout(&app, &session).await;
            }
        }
    }
}

/// A chat message from the bot to one stable session.
pub fn bot_message(to: &str, text: &str) -> Vec<u8> {
    packets::send_message(&Message { sender: "Shrine".into(), text: text.into(), recipient: to.into(), sender_id: BOT_ID })
}
