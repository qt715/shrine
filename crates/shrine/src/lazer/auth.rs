//! OAuth password/refresh grants and bearer-token authentication for lazer.

use axum::extract::{FromRequestParts, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::crypto::{md5_hex, random_token};
use crate::fastjson::Json;
use crate::online::now;
use crate::state::AppState;
use crate::users;
use crate::web::form::FormFields;

const TOKEN_LIFETIME: i64 = 24 * 3600;

#[derive(Debug, Clone)]
pub struct BearerUser {
    pub id: i32,
    pub username: String,
}

fn oauth_error(status: StatusCode, error: &str, hint: &str) -> Response {
    (status, Json(json!({"error": error, "error_description": hint, "hint": hint, "message": hint}))).into_response()
}

async fn issue(app: &AppState, user_id: i64) -> anyhow::Result<Response> {
    let access = random_token(32);
    let refresh = random_token(32);
    sqlx::query("INSERT INTO oauth_tokens (access_token, refresh_token, user_id, expires_at, created_at) VALUES (?, ?, ?, ?, ?)")
        .bind(&access)
        .bind(&refresh)
        .bind(user_id)
        .bind(now() + TOKEN_LIFETIME)
        .bind(now())
        .execute(&app.db)
        .await?;
    Ok(Json(json!({"token_type": "Bearer", "access_token": access, "refresh_token": refresh, "expires_in": TOKEN_LIFETIME}))
        .into_response())
}

pub async fn token(State(app): State<AppState>, form: FormFields) -> Response {
    let result = match form.text("grant_type") {
        Some("password") => {
            let username = form.text("username").unwrap_or_default();
            let password = form.text("password").unwrap_or_default();
            match app.auth.login(&app.db, username, &md5_hex(password)).await {
                Ok(Some(user)) if user.can_login() => {
                    tracing::info!(user = %user.username, "lazer login");
                    issue(&app, user.id).await
                }
                Ok(Some(_)) => return oauth_error(StatusCode::UNAUTHORIZED, "invalid_grant", "Your account is restricted."),
                Ok(None) => return oauth_error(StatusCode::UNAUTHORIZED, "invalid_grant", "Incorrect username or password."),
                Err(e) => Err(e),
            }
        }
        Some("refresh_token") => {
            let refresh = form.text("refresh_token").unwrap_or_default();
            let row: Result<Option<(String, i64)>, _> =
                sqlx::query_as("SELECT access_token, user_id FROM oauth_tokens WHERE refresh_token = ?")
                    .bind(refresh)
                    .fetch_optional(&app.db)
                    .await;
            match row {
                Ok(Some((old_access, user_id))) => {
                    let _ = sqlx::query("DELETE FROM oauth_tokens WHERE access_token = ?").bind(&old_access).execute(&app.db).await;
                    app.lazer.tokens.remove(&old_access);
                    match users::by_id(&app.db, user_id).await {
                        Ok(Some(u)) if u.can_login() => issue(&app, user_id).await,
                        _ => return oauth_error(StatusCode::UNAUTHORIZED, "invalid_grant", "Your account is restricted."),
                    }
                }
                Ok(None) => return oauth_error(StatusCode::UNAUTHORIZED, "invalid_grant", "The refresh token is invalid."),
                Err(e) => Err(e.into()),
            }
        }
        _ => return oauth_error(StatusCode::BAD_REQUEST, "unsupported_grant_type", "Unsupported grant type."),
    };
    result.unwrap_or_else(|e| {
        tracing::error!("issuing token failed: {e:#}");
        oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "Internal server error.")
    })
}

pub async fn authenticate(app: &AppState, token: &str) -> Option<BearerUser> {
    if let Some(entry) = app.lazer.tokens.get(token)
        && entry.2 > now()
    {
        return Some(BearerUser { id: entry.0, username: entry.1.clone() });
    }
    let row: Option<(i64, String, i64, i64)> = sqlx::query_as(
        "SELECT u.id, u.username, t.expires_at, u.privileges FROM oauth_tokens t JOIN users u ON u.id = t.user_id
         WHERE t.access_token = ? AND NOT u.is_bot",
    )
    .bind(token)
    .fetch_optional(&app.db)
    .await
    .ok()
    .flatten();
    let (id, username, expires, privileges) = row?;
    if expires <= now() || privileges & users::privileges::UNRESTRICTED == 0 {
        return None;
    }
    app.lazer.tokens.insert(token.to_owned(), (id as i32, username.clone(), expires));
    Some(BearerUser { id: id as i32, username })
}

impl FromRequestParts<AppState> for BearerUser {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self, Self::Rejection> {
        let token = parts
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
            .map(str::to_owned)
            // Browser-style SignalR clients pass the token in the query string.
            .or_else(|| {
                parts
                    .uri
                    .query()
                    .and_then(|q| url::form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == "access_token").map(|(_, v)| v.into_owned()))
            });
        let Some(token) = token else {
            return Err((StatusCode::UNAUTHORIZED, Json(json!({"error": "Unauthorized"}))).into_response());
        };
        match authenticate(app, &token).await {
            Some(user) => {
                if let Some(s) = app.online.lazer(user.id) {
                    s.touch();
                }
                Ok(user)
            }
            None => Err((StatusCode::UNAUTHORIZED, Json(json!({"error": "Unauthorized"}))).into_response()),
        }
    }
}
