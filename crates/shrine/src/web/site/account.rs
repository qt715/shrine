//! Website identity and self-service account settings.

use axum::{
    Form, Router,
    extract::{DefaultBodyLimit, Multipart, Query, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use maud::{Markup, html};
use serde::Deserialize;

use super::session::FormToken;
use super::{Auth, PageResult, SessionUser, SiteError, Viewer, fmt, layout, session};
use crate::{country, crypto, images, online::now, state::AppState, users};

pub const CSS: &str = r#"
.auth-card{max-width:480px;margin:32px auto}
.account-grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,340px),1fr));grid-auto-flow:dense;gap:20px}.account-grid .card{margin:0}.account-grid textarea{min-height:140px}.account-grid form+form{margin-top:10px}
.account-grid .card.wide{grid-column:1/-1}
.account-intro{display:flex;gap:16px;align-items:center;margin-bottom:24px}.session-agent{overflow-wrap:anywhere}
.upload-current{display:block;margin-bottom:12px}.upload-current.banner{width:100%;aspect-ratio:15/4;object-fit:cover;border-radius:8px;background:var(--surface-2)}
.crop{margin-bottom:12px}
.crop-stage{position:relative;overflow:hidden;border-radius:8px;background:var(--surface-2);touch-action:none;cursor:grab;user-select:none}
.crop-stage:active{cursor:grabbing}
.crop-stage.square{width:min(100%,300px);aspect-ratio:1}.crop-stage.banner{width:100%;aspect-ratio:15/4}
.crop-stage img{position:absolute;left:0;top:0;max-width:none;transform-origin:0 0;pointer-events:none}
.crop-stage.square::after{content:"";position:absolute;inset:0;border-radius:22%;box-shadow:0 0 0 999px rgb(0 0 0/.45);pointer-events:none}
.crop-zoom{display:flex;gap:10px;align-items:center;margin-top:10px}.crop-zoom input{flex:1}
"#;
pub const JS: &str = r#"
(() => {
  // Lets the player frame an avatar or banner before uploading. The form posts the frame as
  // source-pixel crop_* fields; without this script the server centres the crop instead.
  for (const form of document.querySelectorAll('form[data-crop]')) {
    const input = form.querySelector('input[type=file]');
    const box = form.querySelector('.crop');
    const stage = box.querySelector('.crop-stage');
    const img = stage.querySelector('img');
    const zoom = box.querySelector('input[type=range]');
    const field = (k) => form.querySelector(`input[name=crop_${k}]`);
    let url, nw = 0, nh = 0, base = 1, scale = 1, ox = 0, oy = 0;
    const size = () => [stage.clientWidth, stage.clientHeight];
    const render = () => {
      const [w, h] = size();
      ox = Math.min(0, Math.max(w - nw * scale, ox));
      oy = Math.min(0, Math.max(h - nh * scale, oy));
      img.style.width = `${nw * scale}px`;
      img.style.height = `${nh * scale}px`;
      img.style.transform = `translate(${ox}px, ${oy}px)`;
      field('x').value = Math.round(-ox / scale);
      field('y').value = Math.round(-oy / scale);
      field('w').value = Math.round(w / scale);
      field('h').value = Math.round(h / scale);
    };
    const zoomTo = (next, cx, cy) => {
      const [w, h] = size();
      cx ??= w / 2; cy ??= h / 2;
      const sx = (cx - ox) / scale, sy = (cy - oy) / scale;
      scale = base * Math.min(8, Math.max(1, next));
      zoom.value = scale / base;
      ox = cx - sx * scale; oy = cy - sy * scale;
      render();
    };
    const fit = () => {
      const [w, h] = size();
      if (!nw || !w) return;
      const factor = scale / base;
      base = Math.max(w / nw, h / nh);
      scale = base * factor;
      render();
    };
    input.addEventListener('change', () => {
      const file = input.files[0];
      if (url) URL.revokeObjectURL(url);
      if (!file) { box.hidden = true; return; }
      url = URL.createObjectURL(file);
      img.onload = () => {
        nw = img.naturalWidth; nh = img.naturalHeight;
        box.hidden = false;
        const [w, h] = size();
        base = scale = Math.max(w / nw, h / nh);
        ox = (w - nw * scale) / 2; oy = (h - nh * scale) / 2;
        zoom.value = 1;
        render();
      };
      img.onerror = () => { box.hidden = true; };
      img.src = url;
    });
    zoom.addEventListener('input', () => zoomTo(Number(zoom.value)));
    stage.addEventListener('wheel', (e) => {
      e.preventDefault();
      const r = stage.getBoundingClientRect();
      zoomTo(scale / base * Math.exp(-e.deltaY / 500), e.clientX - r.left, e.clientY - r.top);
    }, { passive: false });
    let drag = null;
    stage.addEventListener('pointerdown', (e) => { drag = [e.clientX, e.clientY]; stage.setPointerCapture(e.pointerId); });
    stage.addEventListener('pointermove', (e) => {
      if (!drag) return;
      ox += e.clientX - drag[0]; oy += e.clientY - drag[1];
      drag = [e.clientX, e.clientY];
      render();
    });
    stage.addEventListener('pointerup', () => { drag = null; });
    stage.addEventListener('pointercancel', () => { drag = null; });
    stage.addEventListener('keydown', (e) => {
      const step = e.shiftKey ? 40 : 10;
      const moves = { ArrowLeft: [step, 0], ArrowRight: [-step, 0], ArrowUp: [0, step], ArrowDown: [0, -step] };
      if (moves[e.key]) { e.preventDefault(); ox += moves[e.key][0]; oy += moves[e.key][1]; render(); }
    });
    new ResizeObserver(fit).observe(stage);
  }
})();
"#;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/login", get(login_page).post(login))
        .route("/register", get(register_page).post(register))
        .route("/logout", post(logout))
        .route("/home/password", get(forgot))
        .route("/account", get(settings))
        .route(
            "/account/avatar",
            post(|app: State<AppState>, auth: Auth, form: Multipart| upload(app, auth, form, images::Kind::Avatar)).layer(upload_limit()),
        )
        .route(
            "/account/banner",
            post(|app: State<AppState>, auth: Auth, form: Multipart| upload(app, auth, form, images::Kind::Banner)).layer(upload_limit()),
        )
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

fn upload_limit() -> DefaultBodyLimit {
    DefaultBodyLimit::max(images::MAX_UPLOAD + 16384)
}

/// A text field with suggestions: players can type a country's two-letter code or its name.
fn countries(selected: &str) -> Markup {
    html! {
        label { span { "Country · type a name or two-letter code" }
            input type="text" name="country" list="country-list" autocomplete="country" maxlength="60"
                placeholder="e.g. JP or Japan" value=(if selected == "XX" { "" } else { selected });
        }
        datalist #country-list { @for (code, name) in country::NAMES { option value=(code) { (name) } } }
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

async fn login(State(app): State<AppState>, headers: HeaderMap, Form(form): Form<Login>) -> Result<Response, SiteError> {
    FormToken::check(&headers, &form.form_token)?;
    // `AuthCache::login` counts failures and refuses blocked clients; checked here first only to
    // tell the player why.
    let blocked = crate::throttle::LOGINS.blocked(&crate::throttle::login_keys(crate::web::client_ip(), &form.username));
    if !blocked
        && let Some(user) = app.auth.login(&app.db, &form.username, &crypto::md5_hex(&form.password)).await?.filter(users::User::can_login)
    {
        let cookie = session::start(&app, user.id, agent(&headers)).await?;
        return Ok(([(header::SET_COOKIE, cookie)], Redirect::to(safe_next(&form.next))).into_response());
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
    f.country = valid_country(&f.country).map(Into::into).unwrap_or_default();
    let error = if f.country.is_empty() {
        Some("Unknown country. Type a two-letter code such as JP, or the country's name.")
    } else if let Err(e) = users::validate_username(&f.username) {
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
    } else if crate::throttle::REGISTRATIONS.blocked(&crate::throttle::registration_keys(crate::web::client_ip())) {
        Some("Too many accounts were created from your network recently. Please try again later.")
    } else {
        None
    };
    if let Some(error) = error {
        let token = FormToken::issue(&app, &headers);
        let page = layout(&app, &Viewer(None), "Register", register_body(&f, Some(error), &token));
        return Ok(token.apply((axum::http::StatusCode::BAD_REQUEST, page)));
    }
    let id = users::create(&app.db, &f.username, &f.email, &f.password, &f.country).await?;
    crate::throttle::REGISTRATIONS.record(&crate::throttle::registration_keys(crate::web::client_ip()));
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
    let banner = images::banner_url(&app.config, s.user.id);
    let body = html! {
        div.account-intro { img.avatar src={ "/a/" (s.user.id) "?" (app.avatar_version(s.user.id)) } width="72" height="72" alt=""; div { h1 { "Account settings" } p.muted { "Make Shrine yours, " (s.user.username) "." } } }
        @if let Some(saved) = q.saved { div.notice.ok role="status" { (saved) " saved." } }
        @if let Some(error) = q.error { div.notice.error role="alert" { (error) } }
        div.account-grid {
            section.card { h2 { "Avatar" } p.muted { "PNG, JPEG or WebP, up to 5 MiB. Drag and zoom to frame it." }
                img.avatar.upload-current src={ "/a/" (s.user.id) "?" (app.avatar_version(s.user.id)) } width="96" height="96" alt="Current avatar";
                (upload_form(&s, "avatar", "square"))
                form method="post" action="/account/avatar-remove" { (fmt::csrf_field(&s)) button.secondary { "Remove avatar" } }
            }
            section.card.wide { h2 { "Profile banner" } p.muted { "Shown on your profile here and in lazer. A wide picture works best (2400×640)." }
                @if let Some(url) = &banner { img.upload-current.banner src=(url) alt="Current banner"; }
                (upload_form(&s, "banner", "banner"))
                @if banner.is_some() { form method="post" action="/account/banner-remove" { (fmt::csrf_field(&s)) button.secondary { "Remove banner" } } }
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

/// The upper-case code for what the player typed (a code or a country name); empty means
/// "not specified".
fn valid_country(input: &str) -> Result<&'static str, SiteError> {
    if input.trim().is_empty() || input.trim().eq_ignore_ascii_case("XX") {
        return Ok("XX");
    }
    country::lookup(input)
        .ok_or_else(|| SiteError::BadRequest("Unknown country. Type a two-letter code such as JP, or the country's name.".into()))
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
            let country = valid_country(&f.country)?;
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
        "banner-remove" => remove_file(&app.config.data_path(format!("banners/{}.jpg", s.user.id))).await?,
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

fn upload_form(s: &SessionUser, kind: &str, frame: &str) -> Markup {
    html! {
        form.stacked method="post" action={ "/account/" (kind) } enctype="multipart/form-data" data-crop=(frame) {
            (fmt::csrf_field(s))
            @for k in ["x", "y", "w", "h"] { input type="hidden" name={ "crop_" (k) }; }
            label { span { "Choose an image" } input type="file" name="image" accept="image/png,image/jpeg,image/webp" required; }
            div.crop hidden {
                div.crop-stage.(frame) tabindex="0" aria-label="Drag or use the arrow keys to move the picture" { img alt=""; }
                label.crop-zoom { span { "Zoom" } input type="range" min="1" max="8" step="0.01" value="1"; }
            }
            button { "Upload " (kind) }
        }
    }
}

async fn upload(State(app): State<AppState>, Auth(s): Auth, form: Multipart, kind: images::Kind) -> Result<Redirect, SiteError> {
    let name = if kind == images::Kind::Avatar { "Avatar" } else { "Banner" };
    match store_upload(&app, &s, form, kind).await {
        Ok(()) => Ok(Redirect::to(&format!("/account?saved={name}"))),
        Err(SiteError::BadRequest(e)) => {
            Ok(Redirect::to(&format!("/account?error={}", url::form_urlencoded::byte_serialize(e.as_bytes()).collect::<String>())))
        }
        Err(e) => Err(e),
    }
}

async fn store_upload(app: &AppState, s: &SessionUser, mut form: Multipart, kind: images::Kind) -> Result<(), SiteError> {
    const TOO_BIG: &str = "Invalid upload or image exceeds 5 MiB.";
    let mut csrf = String::new();
    let mut bytes = None;
    let mut crop = [None; 4];
    while let Some(field) = form.next_field().await.map_err(|_| SiteError::BadRequest(TOO_BIG.into()))? {
        let slot = match field.name().unwrap_or_default() {
            "image" => {
                bytes = Some(field.bytes().await.map_err(|_| SiteError::BadRequest(TOO_BIG.into()))?);
                continue;
            }
            "csrf" => None,
            "crop_x" => Some(0),
            "crop_y" => Some(1),
            "crop_w" => Some(2),
            "crop_h" => Some(3),
            _ => continue,
        };
        let text = field.text().await.map_err(|_| SiteError::BadRequest("Invalid form.".into()))?;
        match slot {
            Some(i) => crop[i] = text.parse::<u32>().ok(),
            None => csrf = text,
        }
    }
    s.check_csrf(&csrf)?;
    let bytes = bytes.filter(|b| !b.is_empty()).ok_or_else(|| SiteError::BadRequest("Choose an image.".into()))?;
    let crop = match crop {
        [Some(x), Some(y), Some(w), Some(h)] if w > 0 && h > 0 => Some(images::Crop { x, y, w, h }),
        _ => None,
    };
    let encoded = images::process(bytes, crop, kind).await.map_err(|e| SiteError::BadRequest(e.into()))?;
    let id = s.user.id;
    let (dir, stale) = match kind {
        images::Kind::Avatar => ("avatars", Some(if encoded.ext == "png" { "jpg" } else { "png" })),
        images::Kind::Banner => ("banners", None),
    };
    let path = app.config.data_path(format!("{dir}/{id}.{}", encoded.ext));
    // Write then rename, so clients never download a half-written picture.
    let partial = path.with_extension("part");
    tokio::fs::write(&partial, &encoded.bytes).await.map_err(|e| SiteError::Internal(e.into()))?;
    tokio::fs::rename(&partial, &path).await.map_err(|e| SiteError::Internal(e.into()))?;
    if let Some(stale) = stale {
        remove_file(&app.config.data_path(format!("{dir}/{id}.{stale}"))).await?;
        app.refresh_avatar_version(id);
    }
    Ok(())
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
    fn countries_by_code_or_name() {
        assert_eq!(super::valid_country("jp").ok(), Some("JP"));
        assert_eq!(super::valid_country(" Japan ").ok(), Some("JP"));
        assert_eq!(super::valid_country("").ok(), Some("XX"));
        assert!(super::valid_country("Atlantis").is_err());
        assert!(super::valid_country("ZZ").is_err());
    }
}
