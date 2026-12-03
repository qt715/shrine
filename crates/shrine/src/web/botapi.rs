use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, Query, State};
use axum::http::{StatusCode, header, request::Parts};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use serde::Deserialize;
use serde_json::json;

use crate::bots::{self, Bot, BotChat};
use crate::fastjson::Json;
use crate::state::AppState;
use crate::{chat, users};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/bot/v1/messages", post(send))
        .route("/api/bot/v1/channels/{name}", put(join).delete(leave))
        .route("/api/bot/v1/events", get(receive))
        .layer(DefaultBodyLimit::max(64 * 1024))
}

/// A JSON error response; boxed because `Response` is too large to return by value in `Err`.
struct ApiError(Box<Response>);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        *self.0
    }
}

fn error_response(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

fn error(status: StatusCode, message: &str) -> ApiError {
    ApiError(Box::new(error_response(status, message)))
}

fn unauthorized() -> ApiError {
    let mut response = error_response(StatusCode::UNAUTHORIZED, "A valid bot token is required.");
    response.headers_mut().insert(header::WWW_AUTHENTICATE, header::HeaderValue::from_static("Bearer"));
    ApiError(Box::new(response))
}

fn internal(e: impl std::fmt::Display) -> ApiError {
    tracing::error!("bot API failed: {e}");
    error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error.")
}

struct Auth {
    bot: Arc<Bot>,
    hash: [u8; 32],
}

impl FromRequestParts<AppState> for Auth {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self, Self::Rejection> {
        let token = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, token)| {
                scheme.eq_ignore_ascii_case("Bearer") && token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
            })
            .map(|(_, token)| token)
            .ok_or_else(unauthorized)?;
        let hash = bots::hash(token);
        let bot = BotChat::authenticate(app, &hash).await.map_err(internal)?.ok_or_else(unauthorized)?;
        if !bot.allow_request() {
            let mut response = error_response(StatusCode::TOO_MANY_REQUESTS, "Bot request rate exceeded.");
            response.headers_mut().insert(header::RETRY_AFTER, header::HeaderValue::from_static("1"));
            return Err(ApiError(Box::new(response)));
        }
        Ok(Self { bot, hash })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Send {
    channel: Option<String>,
    target_id: Option<i32>,
    text: String,
}

async fn send(State(app): State<AppState>, auth: Auth, Json(f): Json<Send>) -> Result<Response, ApiError> {
    let text = f.text.trim();
    if text.is_empty() {
        return Err(error(StatusCode::UNPROCESSABLE_ENTITY, "Message is empty."));
    }
    let sender = &auth.bot.identity;
    let id = match (f.channel, f.target_id) {
        (Some(name), None) => {
            let channel = app.online.channel(&name).ok_or_else(channel_missing)?;
            {
                let channel = channel.lock();
                if channel.instance {
                    return Err(channel_missing());
                }
                if !channel.bots.contains(&sender.id) {
                    return Err(error(StatusCode::FORBIDDEN, "Join the channel before sending."));
                }
            }
            chat::send_bot_public(&app, sender, &name, text).await.map_err(internal)?
        }
        (None, Some(id)) => {
            let user = users::by_id(&app.db, i64::from(id))
                .await
                .map_err(internal)?
                .ok_or_else(|| error(StatusCode::NOT_FOUND, "No such user."))?;
            chat::send_bot_private(&app, sender, user, text)
                .await
                .map_err(internal)?
                .ok_or_else(|| error(StatusCode::FORBIDDEN, "You cannot message this user."))?
        }
        _ => return Err(error(StatusCode::UNPROCESSABLE_ENTITY, "Supply exactly one of channel or target_id.")),
    };
    Ok((StatusCode::CREATED, Json(json!({"message_id": id}))).into_response())
}

fn channel_missing() -> ApiError {
    error(StatusCode::NOT_FOUND, "No such public channel.")
}

async fn join(State(app): State<AppState>, auth: Auth, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    let channel = app.online.channel(&name).ok_or_else(channel_missing)?;
    let mut channel = channel.lock();
    if channel.instance {
        return Err(channel_missing());
    }
    let id = auth.bot.identity.id;
    if app.bots.get(id).is_none() {
        return Err(unauthorized());
    }
    channel.bots.insert(id);
    Ok(StatusCode::NO_CONTENT)
}

async fn leave(State(app): State<AppState>, auth: Auth, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    let channel = app.online.channel(&name).ok_or_else(channel_missing)?;
    let mut channel = channel.lock();
    if channel.instance {
        return Err(channel_missing());
    }
    channel.bots.remove(&auth.bot.identity.id);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Events {
    prefix: Option<String>,
    wait: Option<u64>,
}

async fn receive(State(app): State<AppState>, auth: Auth, Query(query): Query<Events>) -> Result<Response, ApiError> {
    let _poll = auth.bot.poll.try_lock().map_err(|_| error(StatusCode::CONFLICT, "A poll for this bot is already open."))?;
    let wait = Duration::from_secs(query.wait.unwrap_or(25).min(25));
    let deadline = tokio::time::Instant::now() + wait;
    let prefix = query.prefix.as_deref();
    let mut expired = wait.is_zero();
    let batch = loop {
        let notified = auth.bot.changed.notified();
        let batch = auth.bot.drain(prefix);
        if expired || batch.dropped > 0 || !batch.messages.is_empty() {
            break batch;
        }
        expired = tokio::time::timeout_at(deadline, notified).await.is_err();
        if BotChat::authenticate(&app, &auth.hash).await.map_err(internal)?.is_none() {
            return Err(unauthorized());
        }
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(batch)).into_response())
}

#[cfg(test)]
mod tests;
