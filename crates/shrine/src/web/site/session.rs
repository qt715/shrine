//! Cookie sessions for the website, plus the `Viewer`/`Auth`/`Admin` extractors.

use std::convert::Infallible;

use anyhow::Result;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Redirect, Response};
use sha1::{Digest, Sha1};

use super::SiteError;
use crate::online::now;
use crate::state::AppState;
use crate::users::{self, User, privileges};

pub const COOKIE: &str = "shrine_session";
const LIFETIME_SECS: i64 = 30 * 24 * 3600;

/// A logged-in website user.
#[derive(Clone)]
pub struct SessionUser {
    pub user: User,
    /// Must accompany every state-changing form (see [`SessionUser::check_csrf`]).
    pub csrf: String,
    pub token_hash: String,
}

impl SessionUser {
    pub fn is_admin(&self) -> bool {
        self.user.privileges & (privileges::ADMIN | privileges::OWNER) != 0
    }

    /// Rejects a form whose anti-CSRF token does not match this session.
    pub fn check_csrf(&self, submitted: &str) -> Result<(), SiteError> {
        let (a, b) = (self.csrf.as_bytes(), submitted.as_bytes());
        // Constant-time comparison: the token is a secret.
        let equal = a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0;
        if equal { Ok(()) } else { Err(SiteError::BadRequest("Your form expired. Reload the page and try again.".into())) }
    }
}

/// The current visitor, logged in or not. Never rejects.
pub struct Viewer(pub Option<SessionUser>);

impl Viewer {
    pub fn user(&self) -> Option<&User> {
        self.0.as_ref().map(|s| &s.user)
    }
}

impl FromRequestParts<AppState> for Viewer {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self, Self::Rejection> {
        let Some(token) = cookie(parts, COOKIE) else { return Ok(Self(None)) };
        Ok(Self(lookup(app, &token).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "website session lookup");
            None
        })))
    }
}

/// A logged-in visitor; anonymous visitors are redirected to the login page.
pub struct Auth(pub SessionUser);

impl FromRequestParts<AppState> for Auth {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self, Self::Rejection> {
        let Viewer(session) = Viewer::from_request_parts(parts, app).await.unwrap_or(Viewer(None));
        match session {
            Some(session) => Ok(Self(session)),
            None => {
                let next = parts.uri.path_and_query().map_or("/", |p| p.as_str());
                Err(Redirect::to(&format!("/login?next={}", url::form_urlencoded::byte_serialize(next.as_bytes()).collect::<String>()))
                    .into_response())
            }
        }
    }
}

/// A logged-in admin or owner; everyone else gets 403.
pub struct Admin(pub SessionUser);

impl FromRequestParts<AppState> for Admin {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self, Self::Rejection> {
        let Auth(session) = Auth::from_request_parts(parts, app).await?;
        if session.is_admin() { Ok(Self(session)) } else { Err(SiteError::Forbidden.into_response()) }
    }
}

fn cookie(parts: &Parts, name: &str) -> Option<String> {
    parts.headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key == name).then(|| value.to_owned())
    })
}

fn hash(token: &str) -> String {
    hex::encode(Sha1::digest(token.as_bytes()))
}

async fn lookup(app: &AppState, token: &str) -> Result<Option<SessionUser>> {
    let token_hash = hash(token);
    let row: Option<(i64, String)> = sqlx::query_as("SELECT user_id, csrf FROM web_sessions WHERE token_hash = ? AND expires_at > ?")
        .bind(&token_hash)
        .bind(now())
        .fetch_optional(&app.db)
        .await?;
    let Some((user_id, csrf)) = row else { return Ok(None) };
    let Some(user) = users::by_id(&app.db, user_id).await? else { return Ok(None) };
    // Restricted accounts lose website access along with game access.
    if !user.can_login() {
        return Ok(None);
    }
    Ok(Some(SessionUser { user, csrf, token_hash }))
}

/// Creates a session and returns the `Set-Cookie` value that carries it.
pub async fn start(app: &AppState, user_id: i64, user_agent: &str) -> Result<HeaderValue> {
    let token = crate::crypto::random_token(32);
    let now = now();
    sqlx::query("INSERT INTO web_sessions (token_hash, user_id, csrf, created_at, expires_at, user_agent) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(hash(&token))
        .bind(user_id)
        .bind(crate::crypto::random_token(16))
        .bind(now)
        .bind(now + LIFETIME_SECS)
        .bind(user_agent.chars().take(200).collect::<String>())
        .execute(&app.db)
        .await?;
    sqlx::query("DELETE FROM web_sessions WHERE expires_at <= ?").bind(now).execute(&app.db).await?;
    Ok(HeaderValue::from_str(&format!("{COOKIE}={token}; Path=/; Max-Age={LIFETIME_SECS}; HttpOnly; SameSite=Lax{}", secure_attr(app)))?)
}

/// Ends `session` and returns a `Set-Cookie` value that clears the cookie.
pub async fn end(app: &AppState, session: &SessionUser) -> Result<HeaderValue> {
    sqlx::query("DELETE FROM web_sessions WHERE token_hash = ?").bind(&session.token_hash).execute(&app.db).await?;
    Ok(HeaderValue::from_str(&format!("{COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax{}", secure_attr(app)))?)
}

/// Ends every website session of `user_id` except `keep` (e.g. after a password change).
pub async fn end_others(app: &AppState, user_id: i64, keep: Option<&SessionUser>) -> Result<()> {
    let keep = keep.map_or("", |s| s.token_hash.as_str());
    sqlx::query("DELETE FROM web_sessions WHERE user_id = ? AND token_hash != ?").bind(user_id).bind(keep).execute(&app.db).await?;
    Ok(())
}

fn secure_attr(app: &AppState) -> &'static str {
    if crate::web::base_url(&app.config).starts_with("https://") { "; Secure" } else { "" }
}
