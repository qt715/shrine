use std::sync::Arc;

use anyhow::Result;
use shrine_bancho::client::ClientPacket as P;
use shrine_bancho::server as packets;
use shrine_bancho::types::Message;

use crate::online::Session;
use crate::state::AppState;
use crate::users::BOT_ID;
use crate::{chat, multiplayer, users};

/// Maps a channel name as sent by stable to the internal name.
fn internal_channel(session: &Session, name: &str) -> Option<String> {
    let st = session.state.lock();
    match name {
        "#multiplayer" => st.match_id.map(|id| format!("#mp_{id}")),
        "#spectator" => {
            let host = st.spectating.or_else(|| (!st.spectators.is_empty()).then_some(session.id()))?;
            Some(format!("#spec_{host}"))
        }
        other => Some(other.to_owned()),
    }
}

pub async fn handle(app: &AppState, session: &Arc<Session>, packet: P) -> Result<()> {
    match packet {
        P::Ping | P::IrcOnly | P::BeatmapInfoRequest => {}
        P::ChangeAction(status) => {
            session.state.lock().status = status;
            let stats = packets::user_stats(&session.stats());
            app.online.broadcast_stable(&stats, None);
            crate::lazer::presence::user_status_changed(app, session.id());
        }
        P::RequestStatusUpdate => session.enqueue(&packets::user_stats(&session.stats())),
        P::Logout => {
            // stable sends a logout right after logging in when switching accounts/servers.
            if session.login_time.elapsed().as_secs_f32() > 1.0 {
                tracing::info!(user = %session.identity.username, "stable logout");
                super::logout(app, session).await;
            }
        }
        P::SendPublicMessage(msg) => {
            let Some(channel) = internal_channel(session, &msg.recipient) else { return Ok(()) };
            if msg.text.trim().is_empty() || !session.state.lock().channels.contains(&channel) {
                return Ok(());
            }
            if session.state.lock().silence_end > crate::online::now() {
                return Ok(());
            }
            chat::send_public(app, session, &channel, &msg.text).await?;
        }
        P::SendPrivateMessage(msg) => {
            if msg.text.trim().is_empty() || session.state.lock().silence_end > crate::online::now() {
                return Ok(());
            }
            let Some(target) = users::by_name(&app.db, &msg.recipient).await? else { return Ok(()) };
            chat::send_private(app, session, target, &msg.text).await?;
        }
        P::ChannelJoin(name) => {
            if let Some(channel) = internal_channel(session, &name) {
                let instance = app.online.channel(&channel).map(|c| c.lock().instance).unwrap_or(true);
                // Instanced channels are joined implicitly with the match/spectating.
                if !instance && !app.online.join_channel(session, &channel) {
                    session.enqueue(&packets::channel_kick(&name));
                }
            }
        }
        P::ChannelPart(name) => {
            // Closing a PM tab also arrives here; only real channels start with '#'.
            if name.starts_with('#')
                && let Some(channel) = internal_channel(session, &name)
                && !app.online.channel(&channel).is_some_and(|c| c.lock().instance)
            {
                app.online.leave_channel(session, &channel, false);
            }
        }
        P::FriendAdd(id) => {
            if id != session.id() && users::by_id(&app.db, i64::from(id)).await?.is_some() {
                sqlx::query("INSERT OR IGNORE INTO friends (user_id, friend_id) VALUES (?, ?)")
                    .bind(session.id())
                    .bind(id)
                    .execute(&app.db)
                    .await?;
                session.state.lock().friends.insert(id);
            }
        }
        P::FriendRemove(id) => {
            sqlx::query("DELETE FROM friends WHERE user_id = ? AND friend_id = ?").bind(session.id()).bind(id).execute(&app.db).await?;
            session.state.lock().friends.remove(&id);
        }
        P::ReceiveUpdates(_) => {}
        P::SetAwayMessage(msg) => {
            let text = msg.text.trim();
            session.state.lock().away_message = (!text.is_empty()).then(|| text.to_owned());
            let reply = if text.is_empty() { "You are no longer away.".to_owned() } else { format!("Away message set: {text}") };
            session.enqueue(&super::bot_message(&session.identity.username, &reply));
        }
        P::ToggleBlockNonFriendDms(block) => session.state.lock().block_non_friend_pms = block,
        P::UserStatsRequest(ids) => {
            for id in ids {
                if id == session.id() {
                    continue;
                }
                if let Some(other) = app.online.any(id) {
                    session.enqueue(&packets::user_stats(&other.stats()));
                } else if let Some(bot) = app.bots.get(id) {
                    session.enqueue(&super::bot_presence_packets(id, &bot.identity.username));
                }
            }
        }
        P::UserPresenceRequest(ids) => {
            for id in ids {
                if id == BOT_ID {
                    session.enqueue(&super::bot_presence_packets(BOT_ID, "Shrine"));
                } else if let Some(bot) = app.bots.get(id) {
                    session.enqueue(&super::bot_presence_packets(id, &bot.identity.username));
                } else if let Some(other) = app.online.any(id) {
                    session.enqueue(&packets::user_presence(&other.presence()));
                }
            }
        }
        P::UserPresenceRequestAll => {
            for other in app.online.users() {
                session.enqueue(&packets::user_presence(&other.presence()));
            }
            for bot in app.bots.online() {
                session.enqueue(&super::bot_presence_packets(bot.identity.id, &bot.identity.username));
            }
        }
        P::StartSpectating(host_id) => start_spectating(app, session, host_id),
        P::StopSpectating => stop_spectating(app, session),
        P::SpectateFrames(frames) => {
            let packet = packets::spectate_frames(&frames);
            let spectators: Vec<i32> = session.state.lock().spectators.iter().copied().collect();
            for id in spectators {
                if let Some(s) = app.online.stable(id) {
                    s.enqueue(&packet);
                }
            }
        }
        P::CantSpectate => {
            let Some(host_id) = session.state.lock().spectating else { return Ok(()) };
            let packet = packets::spectator_cant_spectate(session.id());
            if let Some(host) = app.online.stable(host_id) {
                host.enqueue(&packet);
                let others: Vec<i32> = host.state.lock().spectators.iter().copied().collect();
                for id in others.into_iter().filter(|id| *id != session.id()) {
                    if let Some(s) = app.online.stable(id) {
                        s.enqueue(&packet);
                    }
                }
            }
        }
        P::ErrorReport(report) => tracing::debug!(user = %session.identity.username, "client error report: {report}"),
        P::MatchInvite(target_id) => {
            let Some(target) = app.online.stable(target_id) else { return Ok(()) };
            let Some(match_id) = session.state.lock().match_id else { return Ok(()) };
            let Some((name, password)) = app.matches.get(match_id).map(|m| {
                let m = m.lock();
                (m.data.name.clone(), m.data.password.clone())
            }) else {
                return Ok(());
            };
            target.enqueue(&packets::match_invite(&Message {
                sender: session.identity.username.clone(),
                text: format!("Come join my multiplayer match: [osump://{match_id}/{password} {name}]"),
                recipient: target.identity.username.clone(),
                sender_id: session.id(),
            }));
        }
        P::TournamentMatchInfoRequest(id) => {
            if let Some(m) = app.matches.get(id) {
                session.enqueue(&packets::update_match(&m.lock().data, false));
            }
        }
        P::TournamentJoinMatchChannel(_) | P::TournamentLeaveMatchChannel(_) => {}
        other => multiplayer::handle(app, session, other).await?,
    }
    Ok(())
}

fn start_spectating(app: &AppState, session: &Arc<Session>, host_id: i32) {
    if host_id == session.id() {
        return;
    }
    let Some(host) = app.online.stable(host_id) else { return };
    if session.state.lock().spectating == Some(host_id) {
        return;
    }
    stop_spectating(app, session);

    let channel = format!("#spec_{host_id}");
    let first = host.state.lock().spectators.is_empty();
    if first {
        let name = format!("{}'s spectators", host.identity.username);
        app.online.create_channel(&channel, &name, false, true);
        app.online.join_channel(&host, &channel);
    }
    let existing: Vec<i32> = {
        let mut st = host.state.lock();
        let existing = st.spectators.iter().copied().collect();
        st.spectators.insert(session.id());
        existing
    };
    session.state.lock().spectating = Some(host_id);
    app.online.join_channel(session, &channel);

    host.enqueue(&packets::spectator_joined(session.id()));
    let joined = packets::fellow_spectator_joined(session.id());
    for id in existing {
        if let Some(other) = app.online.stable(id) {
            other.enqueue(&joined);
            session.enqueue(&packets::fellow_spectator_joined(id));
        }
    }
}

pub fn stop_spectating(app: &AppState, session: &Arc<Session>) {
    let Some(host_id) = session.state.lock().spectating.take() else { return };
    let channel = format!("#spec_{host_id}");
    app.online.leave_channel(session, &channel, true);
    let Some(host) = app.online.stable(host_id) else { return };
    let remaining: Vec<i32> = {
        let mut st = host.state.lock();
        st.spectators.remove(&session.id());
        st.spectators.iter().copied().collect()
    };
    host.enqueue(&packets::spectator_left(session.id()));
    let left = packets::fellow_spectator_left(session.id());
    for id in &remaining {
        if let Some(other) = app.online.stable(*id) {
            other.enqueue(&left);
        }
    }
    if remaining.is_empty() {
        app.online.leave_channel(&host, &channel, true);
        app.online.remove_channel(&channel);
    }
}

/// Cleanup used on logout: leaves the match, stops spectating and detaches spectators.
pub async fn leave_match_and_spectating(app: &AppState, session: &Arc<Session>) {
    stop_spectating(app, session);
    let spectators: Vec<i32> = session.state.lock().spectators.iter().copied().collect();
    for id in spectators {
        if let Some(s) = app.online.stable(id) {
            stop_spectating(app, &s);
        }
    }
    multiplayer::leave(app, session);
}
