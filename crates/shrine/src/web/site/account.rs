//! Website identity and self-service account settings.
use std::{collections::HashMap, net::SocketAddr, sync::LazyLock};

use axum::{
    Form, Router,
    extract::{ConnectInfo, DefaultBodyLimit, Multipart, Query, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use maud::{Markup, html};
use parking_lot::Mutex;
use serde::Deserialize;

use super::session::FormToken;
use super::{Auth, PageResult, SessionUser, SiteError, Viewer, fmt, layout, session};
use crate::{country, crypto, online::now, state::AppState, users};

pub const CSS: &str = ".auth-card{max-width:480px;margin:32px auto}.account-grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,340px),1fr));gap:20px}.account-grid .card{margin:0}.account-grid textarea{min-height:140px}.account-intro{display:flex;gap:16px;align-items:center;margin-bottom:24px}.session-agent{overflow-wrap:anywhere}";
pub const JS: &str = "";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/login", get(login_page).post(login))
        .route("/register", get(register_page).post(register))
        .route("/logout", post(logout))
        .route("/home/password", get(forgot))
        .route("/account", get(settings))
        .route("/account/avatar", post(avatar).layer(DefaultBodyLimit::max(2 * 1024 * 1024 + 16384)))
        .route("/account/{section}", post(update))
}

#[derive(Default, Deserialize)]
struct Notice {
    next: Option<String>,
    saved: Option<String>,
    error: Option<String>,
}

fn safe_next(next: &str) -> &str {
    if next.starts_with('/') && !next.starts_with("//") && !next.contains('\\') && !next.chars().any(char::is_control) { next } else { "/" }
}

fn field(name: &str, title: &str, kind: &str, value: &str) -> Markup {
    html! { label { span { (title) } input type=(kind) name=(name) value=(value) required; } }
}

fn countries(selected: &str) -> Markup {
    html! {
        label { span { "Country" } select name="country" {
            option value="XX" selected[selected == "XX"] { "Not specified" }
            @for a in b'A'..=b'Z' { @for b in b'A'..=b'Z' {
                @let code = format!("{}{}", a as char, b as char);
                @if country::is_known(&code) && code != "XX" {
                    option value=(code) selected[selected == code] { (fmt::flag(&code)) " " (code) }
                }
            } }
        } }
    }
}

fn login_body(next: &str, error: Option<&str>, token: &FormToken) -> Markup {
    html! { section.card.auth-card {
        p.muted { "WELCOME BACK" } h1 { "Log in to Shrine" }
        p { "Your website and osu! clients share one account." }
        @if let Some(error) = error { div.notice.error role="alert" { (error) } }
        form.stacked method="post" action="/login" {
            (token.field())
            input type="hidden" name="next" value=(safe_next(next));
            (field("username", "Username", "text", ""))
            (field("password", "Password", "password", ""))
            button type="submit" { "Log in" }
        }
        p { a href="/home/password" { "Forgot your password?" } }
        p { "New here? " a href="/register" { "Create an account" } }
    } }
}

async fn login_page(State(app): State<AppState>, viewer: Viewer, headers: HeaderMap, Query(q): Query<Notice>) -> Response {
    let token = FormToken::issue(&app, &headers);
    let page = layout(&app, &viewer, "Log in", login_body(q.next.as_deref().unwrap_or("/"), None, &token));
    token.apply(page)
}

#[derive(Deserialize)]
struct Login {
    username: String,
    password: String,
    #[serde(default)]
    next: String,
    #[serde(default)]
    form_token: String,
}

// Separate name/IP buckets; a window starts at the first failure, never at each retry.
static FAILURES: LazyLock<Mutex<HashMap<String, (i64, u32)>>> = LazyLock::new(Default::default);
fn throttled(keys: &[String], failure: bool) -> bool {
    let now = now();
    let mut entries = FAILURES.lock();
    entries.retain(|_, (start, _)| now - *start < 900);
    if keys.iter().any(|key| entries.get(key).is_some_and(|(_, count)| *count >= 8)) {
        return true;
    }
    if failure {
        for key in keys {
            entries.entry(key.clone()).or_insert((now, 0)).1 += 1;
        }
    }
    false
}

async fn login(
    State(app): State<AppState>,
    peer: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Form(form): Form<Login>,
) -> Result<Response, SiteError> {
    FormToken::check(&headers, &form.form_token)?;
    let mut keys = vec![format!("name:{}", users::safe_name(&form.username))];
    let peer = peer.map(|axum::Extension(ConnectInfo(peer))| peer);
    if let Some(ip) = crate::config::client_ip(&app.config, &headers, peer) {
        keys.push(format!("ip:{ip}"));
    }
    let blocked = throttled(&keys, false);
    if !blocked {
        if let Some(user) = app.auth.login(&app.db, &form.username, &crypto::md5_hex(&form.password)).await?.filter(users::User::can_login)
        {
            let cookie = session::start(&app, user.id, agent(&headers)).await?;
            return Ok(([(header::SET_COOKIE, cookie)], Redirect::to(safe_next(&form.next))).into_response());
        }
        throttled(&keys, true);
    }
    let message = if blocked {
        "Too many attempts. Please try again after 15 minutes."
    } else {
        "Unable to log in. Check your username and password."
    };
    let token = FormToken::issue(&app, &headers);
    let page = layout(&app, &Viewer(None), "Log in", login_body(&form.next, Some(message), &token));
    Ok(token.apply((if blocked { axum::http::StatusCode::TOO_MANY_REQUESTS } else { axum::http::StatusCode::BAD_REQUEST }, page)))
}

fn agent(headers: &HeaderMap) -> &str {
    headers.get(header::USER_AGENT).and_then(|h| h.to_str().ok()).unwrap_or("Unknown browser")
}

#[derive(Default, Deserialize)]
struct Registration {
    #[serde(default)]
    username: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    confirm: String,
    #[serde(default)]
    country: String,
    #[serde(default)]
    form_token: String,
}

fn register_body(form: &Registration, error: Option<&str>, token: &FormToken) -> Markup {
    html! { section.card.auth-card {
        p.muted { "YOUR NEXT PLAY STARTS HERE" } h1 { "Join Shrine" }
        p { "One account for stable, lazer and the community." }
        @if let Some(error) = error { div.notice.error role="alert" { (error) } }
        form.stacked method="post" action="/register" {
            (token.field())
            (field("username", "Username · 2–15 characters", "text", &form.username))
            (field("email", "Email", "email", &form.email))
            (field("password", "Password · 8–72 characters", "password", ""))
            (field("confirm", "Confirm password", "password", ""))
            (countries(if form.country.is_empty() { "XX" } else { &form.country }))
            button type="submit" { "Create account" }
        }
        p { a href="/login" { "Already have an account? Log in" } }
    } }
}

async fn register_page(State(app): State<AppState>, viewer: Viewer, headers: HeaderMap) -> Result<Response, SiteError> {
    if !app.config.server.allow_registration {
        return Err(SiteError::Forbidden);
    }
    let token = FormToken::issue(&app, &headers);
    let page = layout(&app, &viewer, "Register", register_body(&Registration::default(), None, &token));
    Ok(token.apply(page))
}

async fn register(State(app): State<AppState>, headers: HeaderMap, Form(mut f): Form<Registration>) -> Result<Response, SiteError> {
    if !app.config.server.allow_registration {
        return Err(SiteError::Forbidden);
    }
    FormToken::check(&headers, &f.form_token)?;
    f.username = f.username.trim().into();
    f.email = f.email.trim().to_lowercase();
    f.country = valid_country(&f.country)?.into();
    let error = if let Err(e) = users::validate_username(&f.username) {
        Some(e)
    } else if let Err(e) = users::validate_password(&f.password) {
        Some(e)
    } else if f.password != f.confirm {
        Some("Passwords do not match.")
    } else if !f.email.contains('@') || f.email.len() > 254 {
        Some("Enter a valid email address.")
    } else if users::by_name(&app.db, &f.username).await?.is_some() {
        Some("That username is already taken.")
    } else if sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users WHERE email = ?").bind(&f.email).fetch_one(&app.db).await? > 0 {
        Some("That email is already in use.")
    } else {
        None
    };
    if let Some(error) = error {
        let token = FormToken::issue(&app, &headers);
        let page = layout(&app, &Viewer(None), "Register", register_body(&f, Some(error), &token));
        return Ok(token.apply((axum::http::StatusCode::BAD_REQUEST, page)));
    }
    let id = users::create(&app.db, &f.username, &f.email, &f.password, &f.country).await?;
    let cookie = session::start(&app, id, agent(&headers)).await?;
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to(&format!("/users/{id}"))).into_response())
}

#[derive(Deserialize)]
struct Csrf {
    csrf: String,
}
async fn logout(State(app): State<AppState>, Auth(s): Auth, Form(f): Form<Csrf>) -> Result<Response, SiteError> {
    s.check_csrf(&f.csrf)?;
    Ok(([(header::SET_COOKIE, session::end(&app, &s).await?)], Redirect::to("/")).into_response())
}

async fn forgot(State(app): State<AppState>, viewer: Viewer) -> PageResult {
    Ok(layout(
        &app,
        &viewer,
        "Password help",
        html! { section.card.auth-card {
            p.muted { "ACCOUNT RECOVERY" } h1 { "Need a new password?" }
            p { "Shrine does not send password-reset emails. Contact a server administrator, who can reset your password from the admin panel." }
            p { "Never share your current password. An administrator can give you a temporary password; change it in settings after logging in." }
            @if viewer.0.is_some() { a.button href="/account" { "Open account settings" } }
            @else { a href="/login" { "Back to log in" } }
        } },
    ))
}

async fn settings(State(app): State<AppState>, Auth(s): Auth, Query(q): Query<Notice>) -> PageResult {
    let sessions: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT token_hash, created_at, user_agent FROM web_sessions WHERE user_id=? AND expires_at>? ORDER BY created_at DESC",
    )
    .bind(s.user.id)
    .bind(now())
    .fetch_all(&app.db)
    .await?;
    let body = html! {
        div.account-intro { (fmt::avatar(s.user.id, 72)) div { h1 { "Account settings" } p.muted { "Make Shrine yours, " (s.user.username) "." } } }
        @if let Some(saved) = q.saved { div.notice.ok role="status" { (saved) " saved." } }
        @if let Some(error) = q.error { div.notice.error role="alert" { (error) } }
        div.account-grid {
            section.card { h2 { "Avatar" } p.muted { "PNG or JPEG, up to 2 MiB." }
                form.stacked method="post" action="/account/avatar" enctype="multipart/form-data" {
                    (fmt::csrf_field(&s)) label { span { "Choose an image" } input type="file" name="avatar" accept="image/png,image/jpeg" required; }
                    button { "Upload avatar" }
                }
                form method="post" action="/account/avatar-remove" { (fmt::csrf_field(&s)) button.secondary { "Remove avatar" } }
            }
            section.card { h2 { "Username" } p.muted { "Log out of osu! before changing your name." }
                form.stacked method="post" action="/account/username" { (fmt::csrf_field(&s)) (field("value", "Username", "text", &s.user.username)) button { "Save username" } }
            }
            section.card { h2 { "Password" }
                form.stacked method="post" action="/account/password" { (fmt::csrf_field(&s)) (field("current", "Current password", "password", "")) (field("value", "New password · 8–72 characters", "password", "")) (field("confirm", "Confirm new password", "password", "")) button { "Change password" } }
                p.muted { "Other website sessions and lazer access tokens will be signed out." }
            }
            section.card { h2 { "Email" }
                form.stacked method="post" action="/account/email" { (fmt::csrf_field(&s)) (field("value", "Email address", "email", &s.user.email)) (field("current", "Current password", "password", "")) button { "Save email" } }
            }
            section.card { h2 { "Profile" }
                form.stacked method="post" action="/account/profile" { (fmt::csrf_field(&s)) (countries(&s.user.country))
                    label { span { "About me · plain text, up to 2,000 characters" } textarea name="value" maxlength="2000" { (s.user.userpage) } }
                    button { "Save profile" }
                }
            }
            section.card { h2 { "Active web sessions" }
                @for (hash, created, agent) in sessions {
                    p.session-agent { (agent) @if hash == s.token_hash { " " span.badge { "This session" } } br; small.muted { "Started " (fmt::date(created)) } }
                }
                form method="post" action="/account/sessions" { (fmt::csrf_field(&s)) button.secondary { "Log out other sessions" } }
            }
        }
    };
    Ok(layout(&app, &Viewer(Some(s)), "Account settings", body))
}

fn valid_country(code: &str) -> Result<&str, SiteError> {
    if code.is_empty() {
        return Ok("XX");
    }
    if code == "XX" || country::is_known(code) { Ok(code) } else { Err(SiteError::BadRequest("Choose a known country.".into())) }
}

#[derive(Default, Deserialize)]
struct Update {
    csrf: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    current: String,
    #[serde(default)]
    confirm: String,
    #[serde(default)]
    country: String,
}

pub(super) async fn rename(app: &AppState, id: i64, name: &str) -> Result<(), SiteError> {
    if app.online.any(id as i32).is_some() {
        return Err(SiteError::BadRequest("Log out of osu! stable and lazer before changing this username.".into()));
    }
    users::validate_username(name).map_err(|e| SiteError::BadRequest(e.into()))?;
    if users::by_name(&app.db, name).await?.is_some_and(|u| u.id != id) {
        return Err(SiteError::BadRequest("That username is already taken.".into()));
    }
    sqlx::query("UPDATE users SET username=?, username_safe=? WHERE id=?")
        .bind(name.trim())
        .bind(users::safe_name(name))
        .bind(id)
        .execute(&app.db)
        .await?;
    app.lazer.tokens.retain(|_, v| i64::from(v.0) != id);
    Ok(())
}

pub(super) async fn revoke_oauth(app: &AppState, id: i64) -> Result<(), SiteError> {
    sqlx::query("DELETE FROM oauth_tokens WHERE user_id=?").bind(id).execute(&app.db).await?;
    app.lazer.tokens.retain(|_, v| i64::from(v.0) != id);
    Ok(())
}

async fn update(
    State(app): State<AppState>,
    Auth(s): Auth,
    axum::extract::Path(section): axum::extract::Path<String>,
    Form(f): Form<Update>,
) -> Result<Redirect, SiteError> {
    s.check_csrf(&f.csrf)?;
    let result = update_inner(&app, &s, &section, f).await;
    match result {
        Ok(()) => {
            Ok(Redirect::to(&format!("/account?saved={}", url::form_urlencoded::byte_serialize(section.as_bytes()).collect::<String>())))
        }
        Err(SiteError::BadRequest(e)) => {
            Ok(Redirect::to(&format!("/account?error={}", url::form_urlencoded::byte_serialize(e.as_bytes()).collect::<String>())))
        }
        Err(e) => Err(e),
    }
}

async fn update_inner(app: &AppState, s: &SessionUser, section: &str, f: Update) -> Result<(), SiteError> {
    match section {
        "username" => rename(app, s.user.id, f.value.trim()).await?,
        "password" | "email" => {
            if !app.auth.verify(&s.user, &crypto::md5_hex(&f.current)).await {
                return Err(SiteError::BadRequest("Current password is incorrect.".into()));
            }
            if section == "password" {
                users::validate_password(&f.value).map_err(|e| SiteError::BadRequest(e.into()))?;
                if f.value != f.confirm {
                    return Err(SiteError::BadRequest("Passwords do not match.".into()));
                }
                let hash = users::hash_password(&crypto::md5_hex(&f.value)).await?;
                sqlx::query("UPDATE users SET password_hash=? WHERE id=?").bind(hash).bind(s.user.id).execute(&app.db).await?;
                session::end_others(app, s.user.id, Some(s)).await?;
                revoke_oauth(app, s.user.id).await?;
            } else {
                let email = f.value.trim().to_lowercase();
                if !email.contains('@') || email.len() > 254 {
                    return Err(SiteError::BadRequest("Enter a valid email address.".into()));
                }
                let taken: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE email=? AND id!=?")
                    .bind(&email)
                    .bind(s.user.id)
                    .fetch_one(&app.db)
                    .await?;
                if taken != 0 {
                    return Err(SiteError::BadRequest("That email is already in use.".into()));
                }
                sqlx::query("UPDATE users SET email=? WHERE id=?").bind(email).bind(s.user.id).execute(&app.db).await?;
            }
        }
        "profile" => {
            if f.value.chars().count() > 2000 {
                return Err(SiteError::BadRequest("About me must be at most 2,000 characters.".into()));
            }
            let country = valid_country(&f.country)?.to_uppercase();
            sqlx::query("UPDATE users SET country=?, userpage=? WHERE id=?")
                .bind(country)
                .bind(f.value)
                .bind(s.user.id)
                .execute(&app.db)
                .await?;
        }
        "sessions" => session::end_others(app, s.user.id, Some(s)).await?,
        "avatar-remove" => {
            for ext in ["png", "jpg"] {
                remove_file(&app.config.data_path(format!("avatars/{}.{ext}", s.user.id))).await?;
            }
            app.refresh_avatar_version(s.user.id);
        }
        _ => return Err(SiteError::NotFound),
    }
    Ok(())
}

async fn remove_file(path: &std::path::Path) -> Result<(), SiteError> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(SiteError::Internal(e.into())),
    }
}

async fn avatar(State(app): State<AppState>, Auth(s): Auth, mut form: Multipart) -> Result<Redirect, SiteError> {
    let mut csrf = String::new();
    let mut image = None;
    while let Some(field) = form.next_field().await.map_err(|_| SiteError::BadRequest("Invalid upload or image exceeds 2 MiB.".into()))? {
        match field.name() {
            Some("csrf") => csrf = field.text().await.map_err(|_| SiteError::BadRequest("Invalid form.".into()))?,
            Some("avatar") => {
                let bytes = field.bytes().await.map_err(|_| SiteError::BadRequest("Image exceeds 2 MiB.".into()))?;
                if bytes.len() > 2 * 1024 * 1024 {
                    return Err(SiteError::BadRequest("Image exceeds 2 MiB.".into()));
                }
                let ext = image_extension(&bytes).ok_or_else(|| SiteError::BadRequest("Only PNG and JPEG images are accepted.".into()))?;
                image = Some((bytes, ext));
            }
            _ => {}
        }
    }
    s.check_csrf(&csrf)?;
    let (bytes, ext) = image.ok_or_else(|| SiteError::BadRequest("Choose a PNG or JPEG image.".into()))?;
    let path = app.config.data_path(format!("avatars/{}.{ext}", s.user.id));
    tokio::fs::write(&path, bytes).await.map_err(|e| SiteError::Internal(e.into()))?;
    remove_file(&app.config.data_path(format!("avatars/{}.{}", s.user.id, if ext == "png" { "jpg" } else { "png" }))).await?;
    app.refresh_avatar_version(s.user.id);
    Ok(Redirect::to("/account?saved=Avatar"))
}

fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn redirects_stay_local() {
        for bad in ["//evil.com", "/\\evil.com", "https://evil.com", "javascript:foo", "foo", "/\nfoo"] {
            assert_eq!(super::safe_next(bad), "/");
        }
        assert_eq!(super::safe_next("/users/2?tab=best"), "/users/2?tab=best");
    }
    #[test]
    fn avatar_magic_not_filename() {
        assert_eq!(super::image_extension(b"\x89PNG\r\n\x1a\n"), Some("png"));
        assert_eq!(super::image_extension(&[255, 216, 255, 224]), Some("jpg"));
        assert_eq!(super::image_extension(b"GIF89a"), None);
    }
}
