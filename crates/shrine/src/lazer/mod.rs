//! osu!lazer support: osu-web style API v2, OAuth, notification socket and
//! SignalR hubs. lazer reaches these through a launcher that overrides its
//! endpoint configuration (see the `lazer-devserver-patcher` project).

mod api;
pub mod auth;
pub mod chat;
mod json;
pub mod presence;
pub mod scores;
pub mod rooms;
pub mod session;

use std::sync::atomic::AtomicI64;

use axum::Router;
use axum::routing::{get, post, put};
use dashmap::DashMap;

use crate::signalr;
use crate::state::AppState;

#[derive(Default)]
pub struct LazerState {
    /// access token -> (user id, username, expiry) cache.
    pub tokens: DashMap<String, (i32, String, i64)>,
    /// Open metadata hub connections per user (defines "online on lazer").
    pub connections: DashMap<i32, usize>,
    pub hubs: signalr::Hubs,
    pub replays: DashMap<i64, scores::PendingReplay>,
    pub pm_channels: DashMap<(i32, i32), i64>,
    pub pm_channels_rev: DashMap<i64, (i32, i32)>,
    pub next_pm_channel: AtomicI64,
    pub multiplayer: signalr::multiplayer::MultiplayerState,
}

pub fn router() -> Router<AppState> {
    use api::*;
    Router::new()
        .route("/oauth/token", post(auth::token))
        .route("/api/v2/me", get(me))
        .route("/api/v2/me/{mode}", get(me_mode))
        .route("/api/v2/me/beatmapset-favourites", get(favourites))
        .route("/api/v2/users", get(lookup_users))
        .route("/api/v2/users/lookup", get(lookup_users))
        .route("/api/v2/users/{id}", get(get_user))
        .route("/api/v2/users/{id}/{mode}", get(get_user_mode))
        .route("/api/v2/users/{id}/scores/{kind}", get(scores::user_scores))
        .route("/api/v2/users/{id}/beatmapsets/{kind}", get(empty_list))
        .route("/api/v2/friends", get(friends).post(add_friend))
        .route("/api/v2/friends/{id}", axum::routing::delete(remove_friend))
        .route("/api/v2/blocks", get(empty_list))
        .route("/api/v2/seasonal-backgrounds", get(seasonal_backgrounds))
        .route("/api/v2/beatmaps/lookup", get(beatmap_lookup))
        .route("/api/v2/beatmaps/{id}", get(beatmap))
        .route("/api/v2/beatmaps/{id}/scores", get(scores::leaderboard))
        .route("/api/v2/beatmaps/{id}/solo/scores", post(scores::create_token))
        .route("/api/v2/beatmaps/{id}/solo/scores/{token}", put(scores::submit))
        .route("/api/v2/beatmapsets/search", get(search))
        .route("/api/v2/beatmapsets/lookup", get(beatmapset_lookup))
        .route("/api/v2/beatmapsets/{id}", get(beatmapset))
        .route("/api/v2/beatmapsets/{id}/download", get(download))
        .route("/api/v2/scores/{id}/download", get(scores::download_replay))
        .route("/api/v2/rankings/{mode}/{kind}", get(rankings))
        .merge(rooms::router())
        .route("/api/v2/notifications", get(chat::notifications))
        .route("/notifications", get(chat::socket))
        .route("/api/v2/chat/updates", get(chat::updates))
        .route("/api/v2/chat/ack", post(chat::ack))
        .route("/api/v2/chat/new", post(chat::new_pm))
        .route("/api/v2/chat/channels", get(chat::list_channels).post(chat::create_channel))
        .route("/api/v2/chat/channels/{id}", get(chat::get_channel))
        .route("/api/v2/chat/channels/{id}/users/{user}", put(chat::join_channel).delete(chat::leave_channel))
        .route("/api/v2/chat/channels/{id}/messages", get(chat::get_messages).post(chat::post_message))
        .route("/api/v2/chat/channels/{id}/mark-as-read/{message}", put(chat::mark_read))
        .route("/signalr/{hub}/negotiate", post(signalr::negotiate))
        .route("/signalr/{hub}", get(signalr::connect))
}
