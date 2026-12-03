//! Server moderation, with explicit confirmation and an audit trail.
use super::{Admin, PageResult, SiteError, Viewer, account, fmt, layout, session};
use crate::{
    bots, crypto,
    online::now,
    scores, scoring,
    state::AppState,
    users::{self, privileges as p},
};
use axum::{
    Form, Router,
    extract::{Path, Query, State},
    response::Redirect,
    routing::{get, post},
};
use maud::html;
use serde::Deserialize;

pub const CSS: &str = ".admin-heading{display:flex;gap:16px;align-items:center;margin-bottom:24px}.admin-actions{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,320px),1fr));gap:16px}.admin-actions .card{margin:0}.admin-detail{overflow-wrap:anywhere}.admin-confirm{margin-top:14px}.admin-search{display:flex;gap:10px;flex-wrap:wrap}.admin-search input{flex:1;min-width:180px}";
pub const JS: &str = "";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/admin", get(index))
        .route("/admin/bots", get(bot_index))
        .route("/admin/bots/{action}", post(bot_action))
        .route("/admin/users/{id}", get(user))
        .route("/admin/users/{id}/{action}", post(action))
}

#[derive(Default, Deserialize)]
struct Search {
    #[serde(default)]
    q: String,
    saved: Option<String>,
}

async fn count(app: &AppState, query: &'static str) -> Result<i64, SiteError> {
    Ok(sqlx::query_scalar(query).fetch_one(&app.db).await?)
}

async fn index(State(app): State<AppState>, Admin(s): Admin, Query(q): Query<Search>) -> PageResult {
    let players = count(&app, "SELECT COUNT(*) FROM users WHERE NOT is_bot").await?;
    let scores = count(&app, "SELECT COUNT(*) FROM scores").await?;
    let today = count(&app, "SELECT COUNT(*) FROM scores WHERE created_at>=unixepoch('now','start of day')").await?;
    let maps = count(&app, "SELECT COUNT(*) FROM beatmaps").await?;
    let rooms = count(
        &app,
        "SELECT COUNT(*) FROM lazer_rooms WHERE json_extract(data,'$.ends') IS NULL OR json_extract(data,'$.ends')>unixepoch()",
    )
    .await?;
    let replay_dir = app.config.data_path("replays");
    let bytes = tokio::task::spawn_blocking(move || -> std::io::Result<u64> {
        let mut total = 0;
        for entry in std::fs::read_dir(replay_dir)? {
            let meta = entry?.metadata()?;
            if meta.is_file() {
                total += meta.len();
            }
        }
        Ok(total)
    })
    .await
    .map_err(|e| SiteError::Internal(e.into()))?
    .map_err(|e| SiteError::Internal(e.into()))?;
    let results: Vec<users::User> = sqlx::query_as(
        "SELECT * FROM users WHERE NOT is_bot AND (instr(lower(username),lower(?))>0 OR CAST(id AS TEXT)=?) ORDER BY id LIMIT 50",
    )
    .bind(q.q.trim())
    .bind(q.q.trim())
    .fetch_all(&app.db)
    .await?;
    let log: Vec<(String, i64, String, String, String, i64)> = sqlx::query_as("SELECT a.username,l.target_id,t.username,l.action,l.detail,l.created_at FROM admin_log l JOIN users a ON a.id=l.actor_id JOIN users t ON t.id=l.target_id ORDER BY l.id DESC LIMIT 50").fetch_all(&app.db).await?;
    Ok(layout(
        &app,
        &Viewer(Some(s)),
        "Administration",
        html! {
            p.muted { "SERVER OPERATIONS" } h1 { "Administration" } p { "A live overview of Shrine and its community." }
            div.stats {
                @for (label, value) in [("Players",fmt::number(players)), ("Online · stable", app.online.stable_sessions().len().to_string()), ("Online · lazer", app.online.lazer_sessions().len().to_string()), ("Scores",fmt::number(scores)), ("Scores today · UTC",fmt::number(today)), ("Cached beatmaps",fmt::number(maps)), ("Active lazer rooms",fmt::number(rooms)), ("Replay storage",format!("{:.2} MiB",bytes as f64/1048576.0))] {
                    div.stat { div.label { (label) } div.value { (value) } }
                }
            }
            h2 { "Find a player" }
            section.card {
                form.admin-search method="get" action="/admin" { input name="q" value=(q.q) placeholder="Username or player ID" aria-label="Search users"; button { "Search" } }
                div.table-scroll { table { thead { tr { th { "Player" } th { "Account" } th { "Manage" } } } tbody {
                    @for u in &results { tr { td { (fmt::user_link(u.id,&u.username,&u.country)) } td { @if u.can_login() { "Active" } @else { "Restricted" } } td { a href={ "/admin/users/" (u.id) } { "Manage →" } } } }
                    @if results.is_empty() { tr { td colspan="3" { "No matching players." } } }
                } } }
            }
            h2 { "Chat bots" }
            section.card { p { "Create chat-only accounts and manage their API tokens." } a href="/admin/bots" { "Manage bots →" } }
            h2 { "Recent admin actions" }
            section.card.table-scroll { @if log.is_empty() { p.muted { "No admin actions yet." } } @else {
                table { thead { tr { th { "When" } th { "Actor" } th { "Account" } th { "Action" } th { "Detail" } } } tbody {
                    @for (actor,id,target,action,detail,time) in log {
                        tr { td { (fmt::date(time)) } td { (actor) } td { @if action.starts_with("bot.") { (target) } @else { a href={ "/admin/users/" (id) } { (target) } } } td { (action) } td.admin-detail { (detail) } }
                    }
                } }
            } }
        },
    ))
}

async fn bot_index(State(app): State<AppState>, Admin(s): Admin) -> PageResult {
    let bots = bots::list(&app.db).await?;
    Ok(layout(
        &app,
        &Viewer(Some(s.clone())),
        "Manage bots",
        html! {
            p { a href="/admin" { "← Administration" } }
            h1 { "Chat bots" }
            p { "Bots can join public chat and send and receive messages with an API token. They cannot log in or play." }
            section.card {
                h2 { "Create bot" }
                form.stacked method="post" action="/admin/bots/add" {
                    (fmt::csrf_field(&s))
                    label { span { "Username" } input name="name" required; }
                    label { span { "Owner username (defaults to you)" } input name="owner"; }
                    label.admin-confirm { input type="checkbox" name="confirm" value="yes" required; " I confirm creating this bot." }
                    button { "Create bot" }
                }
            }
            h2 { "Active bots" }
            @if bots.is_empty() { p.muted { "No managed bots yet." } }
            div.admin-actions {
                @for (id, name, owner) in bots {
                    section.card {
                        h3 { (name) }
                        p.muted { "Bot #" (id) " · Owner: " (owner.as_deref().unwrap_or("None")) }
                        form.stacked method="post" action="/admin/bots/rotate" {
                            (fmt::csrf_field(&s))
                            input type="hidden" name="name" value=(name);
                            label.admin-confirm { input type="checkbox" name="confirm" value="yes" required; " Replace the token for " (name) "." }
                            button.secondary { "Rotate token" }
                        }
                        form.stacked method="post" action="/admin/bots/remove" {
                            (fmt::csrf_field(&s))
                            input type="hidden" name="name" value=(name);
                            label { span { "Type the bot's username to confirm" } input name="typed" required autocomplete="off"; }
                            label.admin-confirm { input type="checkbox" name="confirm" value="yes" required; " Retire this bot and revoke its token." }
                            button.danger { "Remove bot" }
                        }
                    }
                }
            }
        },
    ))
}

#[derive(Deserialize)]
struct BotAction {
    csrf: String,
    name: String,
    #[serde(default)]
    owner: String,
    #[serde(default)]
    confirm: String,
    #[serde(default)]
    typed: String,
}

async fn bot_action(
    State(app): State<AppState>,
    Admin(s): Admin,
    Path(action): Path<String>,
    Form(f): Form<BotAction>,
) -> Result<axum::response::Response, SiteError> {
    use axum::http::header;
    use axum::response::IntoResponse;
    s.check_csrf(&f.csrf)?;
    if f.confirm != "yes" {
        return Err(SiteError::BadRequest("Confirm this action before submitting.".into()));
    }
    let owner = f.owner.trim();
    let owner = if owner.is_empty() { &s.user.username } else { owner };
    let mut tx = app.db.begin().await?;
    let (id, token, audit, detail) = match action.as_str() {
        "add" => {
            let (id, token) = bots::create(&mut tx, &f.name, Some(owner)).await.map_err(bot_error)?;
            (id, Some(token), "bot.add", "Bot created")
        }
        "rotate" => {
            let (id, token) = bots::rotate(&mut tx, &f.name).await.map_err(bot_error)?;
            (id, Some(token), "bot.rotate", "Token replaced")
        }
        "remove" => {
            if f.typed != f.name {
                return Err(SiteError::BadRequest("The confirmation username does not match.".into()));
            }
            let id = bots::remove(&mut tx, &f.name).await.map_err(bot_error)?;
            (id, None, "bot.remove", "Bot retired; token revoked")
        }
        _ => return Err(SiteError::NotFound),
    };
    audit_tx(&mut tx, s.user.id, id, audit, detail).await?;
    tx.commit().await?;
    if let Err(e) = bots::BotChat::refresh(&app).await {
        tracing::warn!("refreshing bot presence: {e}");
    }
    if let Some(token) = token {
        let page = layout(
            &app,
            &Viewer(Some(s)),
            "Bot API token",
            html! {
                h1 { "Bot API token" }
                section.card.admin-detail {
                    h2 { (f.name.trim()) " · token shown once" }
                    p { "Copy this token now and store it securely. Anyone with the token can send and read chat as this bot." }
                    p { code { (token) } }
                    p { a href="/admin/bots" { "Back to bot management →" } }
                }
            },
        );
        Ok(([(header::CACHE_CONTROL, "no-store")], page).into_response())
    } else {
        Ok(Redirect::to("/admin/bots").into_response())
    }
}

fn bot_error(e: bots::Error) -> SiteError {
    match e {
        bots::Error::Invalid(message) => SiteError::BadRequest(message.into()),
        bots::Error::NotFound => SiteError::NotFound,
        bots::Error::Database(e) => e.into(),
    }
}

fn role_name(bits: i64) -> &'static str {
    if bits & p::OWNER != 0 {
        "owner"
    } else if bits & p::ADMIN != 0 {
        "admin"
    } else if bits & p::MODERATOR != 0 {
        "moderator"
    } else if bits & p::SUPPORTER != 0 {
        "supporter"
    } else {
        "player"
    }
}

async fn user(State(app): State<AppState>, Admin(s): Admin, Path(id): Path<i64>, Query(q): Query<Search>) -> PageResult {
    render_user(&app, s, id, q.saved.as_deref(), None).await
}

async fn render_user(app: &AppState, s: session::SessionUser, id: i64, notice: Option<&str>, temporary: Option<&str>) -> PageResult {
    let u = users::by_id(&app.db, id).await?.filter(|u| !u.is_bot).ok_or(SiteError::NotFound)?;
    let counts: Vec<(String, i64, i64)> =
        sqlx::query_as("SELECT client,mode,COUNT(*) FROM scores WHERE user_id=? GROUP BY client,mode ORDER BY client,mode")
            .bind(id)
            .fetch_all(&app.db)
            .await?;
    let privileges = [
        (p::UNRESTRICTED, "unrestricted"),
        (p::VERIFIED, "verified"),
        (p::SUPPORTER, "supporter"),
        (p::MODERATOR, "moderator"),
        (p::ADMIN, "admin"),
        (p::OWNER, "owner"),
    ];
    Ok(layout(
        app,
        &Viewer(Some(s.clone())),
        "Manage player",
        html! {
            p { a href="/admin" { "← Administration" } }
            div.admin-heading { (fmt::avatar(id,72)) div { h1 { (u.username) } p.muted { "Player #" (id) " · " (role_name(u.privileges)) } } }
            @if let Some(notice)=notice { div.notice.ok role="status" { (notice) } }
            @if let Some(password)=temporary { div.notice.ok { strong { "Temporary password — shown once" } p { code { (password) } } p { "Share privately with this player. They should change it immediately in account settings." } } }
            div.grid.two {
                section.card.admin-detail { h2 { "Account details" } p { "Email: " (u.email) } p { "Country: " (fmt::flag(&u.country)) " " (u.country) }
                    p { "Created: " (fmt::date(u.created_at)) } p { "Last seen: " (fmt::ago(u.last_seen)) }
                    p { "Privileges (" (u.privileges) "): " @for (bit,name) in privileges { @if u.privileges & bit != 0 { span.badge { (name) } " " } } }
                    p { "Silence: " @if u.silence_end>now() { "until " (fmt::date(u.silence_end)) } @else { "Not silenced" } }
                    p { a href={ "/users/" (id) } { "View public profile →" } }
                }
                section.card { h2 { "Game sessions & scores" }
                    @for (name,online) in [("stable",app.online.stable(id as i32)),("lazer",app.online.lazer(id as i32))] {
                        p { (name) ": " @if let Some(session)=online { "Online · last request " (fmt::ago(session.last_seen())) } @else { "Offline" } }
                    }
                    @if counts.is_empty() { p.muted { "No scores submitted." } }
                    @for (client,mode,count) in counts { p { (client) " · " (fmt::mode_name(mode)) ": " (fmt::number(count)) } }
                }
            }
            h2 { "Moderation tools" }
            p.muted { "Every action requires confirmation and is recorded in the audit log." }
            div.admin-actions {
                @for (action,title,description) in [
                    ("role","Change role","Only owners can grant or revoke admin and owner roles."),
                    ("restriction","Account access","Restricting revokes web and OAuth sessions immediately and disconnects game sessions. Stable is rejected at its next poll; lazer receives 401 on its next authenticated request. Already-open sockets close on reconnect."),
                    ("silence","Chat silence","Applies immediately to stable and lazer chat, including online sessions. Use 0 to clear."),
                    ("rename","Rename player","The player must log out of both game clients first."),
                    ("password","Reset password","Generates a temporary password shown once. Revokes all web sessions and lazer tokens."),
                    ("wipe","Wipe scores","Permanently deletes selected scores and replay files, then resets and recalculates statistics.")
                ] {
                    section.card { h3 { (title) } p.muted { (description) }
                        form.stacked method="post" action={ "/admin/users/" (id) "/" (action) } {
                            (fmt::csrf_field(&s))
                            @match action {
                                "role" => { label { span { "Role" } select name="value" { @for role in ["player","supporter","moderator","admin","owner"] { option selected[role==role_name(u.privileges)] { (role) } } } } }
                                "restriction" => { label { span { "Access" } select name="value" { option value="restrict" { "Restrict account" } option value="unrestrict" { "Unrestrict account" } } } }
                                "silence" => { label { span { "Minutes · 0–525600" } input type="number" min="0" max="525600" name="value" value="30" required; } }
                                "rename" => { label { span { "New username" } input name="value" value=(u.username) required; } }
                                "wipe" => { label { span { "Scope" } select name="value" { option value="all" { "All modes" } @for mode in 0..4 { option value=(mode) { (fmt::mode_name(mode)) } } } } }
                                _ => {}
                            }
                            @if action=="wipe" { label { span { "Type the current username to confirm" } input name="typed" required autocomplete="off"; } }
                            label.admin-confirm { input type="checkbox" name="confirm" value="yes" required; " I confirm this action for " (u.username) "." }
                            button class=(if action=="wipe" || action=="restriction" { "danger" } else { "secondary" }) { (title) }
                        }
                    }
                }
            }
        },
    ))
}

#[derive(Deserialize)]
struct Action {
    csrf: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    confirm: String,
    #[serde(default)]
    typed: String,
}

async fn action(
    State(app): State<AppState>,
    Admin(s): Admin,
    Path((id, action)): Path<(i64, String)>,
    Form(f): Form<Action>,
) -> Result<axum::response::Response, SiteError> {
    use axum::response::IntoResponse;
    s.check_csrf(&f.csrf)?;
    if f.confirm != "yes" {
        return Err(SiteError::BadRequest("Confirm this action before submitting.".into()));
    }
    let target = users::by_id(&app.db, id).await?.filter(|u| !u.is_bot).ok_or(SiteError::NotFound)?;
    let owner = s.user.privileges & p::OWNER != 0;
    if target.privileges & (p::ADMIN | p::OWNER) != 0 && !owner {
        return Err(SiteError::Forbidden);
    }
    let mut temporary = None;
    let detail;
    match action.as_str() {
        "role" => {
            let bits = match f.value.as_str() {
                "player" => 0,
                "supporter" => p::SUPPORTER,
                "moderator" => p::MODERATOR,
                "admin" => p::ADMIN,
                "owner" => p::OWNER,
                _ => return Err(SiteError::BadRequest("Unknown role.".into())),
            };
            if !owner && bits & (p::ADMIN | p::OWNER) != 0 {
                return Err(SiteError::Forbidden);
            }
            let mut tx = app.db.begin().await?;
            // Acquire SQLite's write lock before checking the last-owner invariant.
            sqlx::query("UPDATE users SET privileges=privileges WHERE id=?").bind(id).execute(&mut *tx).await?;
            let current: i64 = sqlx::query_scalar("SELECT privileges FROM users WHERE id=?").bind(id).fetch_one(&mut *tx).await?;
            if !owner && current & (p::ADMIN | p::OWNER) != 0 {
                return Err(SiteError::Forbidden);
            }
            if current & p::OWNER != 0 && bits & p::OWNER == 0 {
                let owners: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE privileges & 32 != 0").fetch_one(&mut *tx).await?;
                if id == s.user.id || owners <= 1 {
                    return Err(SiteError::BadRequest("You cannot demote yourself out of owner or demote the last owner.".into()));
                }
            }
            sqlx::query("UPDATE users SET privileges=(privileges & 3) | ? WHERE id=?").bind(bits).bind(id).execute(&mut *tx).await?;
            audit_tx(&mut tx, s.user.id, id, &action, &f.value).await?;
            tx.commit().await?;
            app.webhooks.emit(crate::webhooks::Event::AdminAction { actor_id: s.user.id, user_id: id, action, detail: f.value });
            disconnect(&app, id).await;
            return Ok(Redirect::to(&format!("/admin/users/{id}?saved=Role%20updated")).into_response());
        }
        "restriction" => {
            if f.value != "restrict" && f.value != "unrestrict" {
                return Err(SiteError::BadRequest("Choose an access action.".into()));
            }
            if f.value == "restrict" && target.privileges & p::OWNER != 0 {
                return Err(SiteError::BadRequest("Demote this owner before restricting the account.".into()));
            }
            sqlx::query("UPDATE users SET privileges=CASE WHEN ?='restrict' THEN privileges & ~1 ELSE privileges | 1 END WHERE id=?")
                .bind(&f.value)
                .bind(id)
                .execute(&app.db)
                .await?;
            app.boards.clear();
            session::end_others(&app, id, None).await?;
            account::revoke_oauth(&app, id).await?;
            disconnect(&app, id).await;
            detail = f.value;
        }
        "silence" => {
            let minutes: i64 = f
                .value
                .parse()
                .ok()
                .filter(|v| (0..=525600).contains(v))
                .ok_or_else(|| SiteError::BadRequest("Minutes must be between 0 and 525600.".into()))?;
            let until = if minutes == 0 { 0 } else { now() + minutes * 60 };
            sqlx::query("UPDATE users SET silence_end=? WHERE id=?").bind(until).bind(id).execute(&app.db).await?;
            for session in [app.online.stable(id as i32), app.online.lazer(id as i32)].into_iter().flatten() {
                session.state.lock().silence_end = until;
                session.enqueue(&shrine_bancho::server::silence_end((until - now()).max(0) as i32));
            }
            detail = format!("{minutes} minutes");
        }
        "rename" => {
            account::rename(&app, id, f.value.trim()).await?;
            detail = format!("{} → {}", target.username, f.value.trim());
        }
        "password" => {
            let password = crypto::random_token(12);
            let hash = crate::users::hash_password(&crypto::md5_hex(&password)).await?;
            sqlx::query("UPDATE users SET password_hash=? WHERE id=?").bind(hash).bind(id).execute(&app.db).await?;
            session::end_others(&app, id, None).await?;
            account::revoke_oauth(&app, id).await?;
            temporary = Some(password);
            detail = "Temporary password generated; all sessions revoked".into();
        }
        "wipe" => {
            if f.typed != target.username {
                return Err(SiteError::BadRequest("The confirmation username does not match.".into()));
            }
            let modes: Vec<i64> = if f.value == "all" {
                (0..4).collect()
            } else {
                vec![
                    f.value
                        .parse()
                        .ok()
                        .filter(|v| (0..4).contains(v))
                        .ok_or_else(|| SiteError::BadRequest("Choose a valid mode.".into()))?,
                ]
            };
            let mut tx = app.db.begin().await?;
            let mut replays = Vec::new();
            for mode in &modes {
                let ids: Vec<i64> =
                    sqlx::query_scalar("SELECT id FROM scores WHERE user_id=? AND mode=?").bind(id).bind(mode).fetch_all(&mut *tx).await?;
                for score in &ids {
                    sqlx::query("DELETE FROM lazer_pins WHERE score_id=?").bind(score).execute(&mut *tx).await?;
                    sqlx::query("UPDATE lazer_room_scores SET score_id=NULL WHERE score_id=?").bind(score).execute(&mut *tx).await?;
                    sqlx::query("UPDATE score_tokens SET score_id=NULL WHERE score_id=?").bind(score).execute(&mut *tx).await?;
                }
                sqlx::query("DELETE FROM scores WHERE user_id=? AND mode=?").bind(id).bind(mode).execute(&mut *tx).await?;
                sqlx::query("DELETE FROM user_stats WHERE user_id=? AND mode=?").bind(id).bind(mode).execute(&mut *tx).await?;
                sqlx::query("INSERT INTO user_stats(user_id,mode) VALUES(?,?)").bind(id).bind(mode).execute(&mut *tx).await?;
                replays.extend(ids);
            }
            audit_tx(&mut tx, s.user.id, id, &action, &f.value).await?;
            tx.commit().await?;
            app.boards.clear();
            app.webhooks.emit(crate::webhooks::Event::AdminAction { actor_id: s.user.id, user_id: id, action, detail: f.value });
            for score in replays {
                match tokio::fs::remove_file(scores::replay_path(&app, score)).await {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(SiteError::Internal(e.into())),
                }
            }
            for mode in modes {
                scoring::recalculate_stats(&app.db, &app.config.beatmaps, id, mode).await?;
            }
            app.boards.clear();
            disconnect(&app, id).await;
            return Ok(Redirect::to(&format!("/admin/users/{id}?saved=Scores%20wiped")).into_response());
        }
        _ => return Err(SiteError::NotFound),
    }
    sqlx::query("INSERT INTO admin_log(actor_id,target_id,action,detail,created_at) VALUES(?,?,?,?,?)")
        .bind(s.user.id)
        .bind(id)
        .bind(&action)
        .bind(&detail)
        .bind(now())
        .execute(&app.db)
        .await?;
    if app.webhooks.enabled(crate::webhooks::Kind::AdminAction) {
        let action = if action == "restriction" { detail.clone() } else { action };
        app.webhooks.emit(crate::webhooks::Event::AdminAction { actor_id: s.user.id, user_id: id, action, detail });
    }
    if let Some(password) = temporary {
        let mut response = render_user(&app, s, id, Some("Password reset"), Some(&password)).await?.into_response();
        response.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
        Ok(response)
    } else {
        Ok(Redirect::to(&format!("/admin/users/{id}?saved=Changes%20saved")).into_response())
    }
}

async fn audit_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    actor: i64,
    target: i64,
    action: &str,
    detail: &str,
) -> Result<(), SiteError> {
    sqlx::query("INSERT INTO admin_log(actor_id,target_id,action,detail,created_at) VALUES(?,?,?,?,?)")
        .bind(actor)
        .bind(target)
        .bind(action)
        .bind(detail)
        .bind(now())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn disconnect(app: &AppState, id: i64) {
    for session in [app.online.stable(id as i32), app.online.lazer(id as i32)].into_iter().flatten() {
        crate::bancho::leave_match_and_spectating(app, &session).await;
        app.online.remove(&session);
        app.online.broadcast_stable(&shrine_bancho::server::user_logout(id as i32), None);
    }
}
