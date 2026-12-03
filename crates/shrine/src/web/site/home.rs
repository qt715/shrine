use super::{PageResult, Viewer, fmt, layout};
use crate::{scores::ScoreRow, state::AppState, users::User};
use axum::{Router, extract::State, routing::get};
use maud::html;

pub const CSS: &str = r#"
.home-hero{padding:36px 30px;background:linear-gradient(125deg,var(--surface),var(--surface-2));border:1px solid var(--border);border-radius:var(--radius);margin-bottom:20px}.home-hero h1{font-size:2.8rem;letter-spacing:-.04em}.home-hero p{max-width:580px;font-size:1.1rem;color:var(--muted)}.home-hero .button{margin-top:8px}.home-play code{display:block;white-space:normal;overflow-wrap:anywhere;padding:10px;margin:10px 0 20px}.home-online{display:flex;flex-wrap:wrap;gap:16px}.home-online a{display:flex;align-items:center;gap:8px}
@media(max-width:480px){.home-hero{padding:26px 20px}.home-hero h1{font-size:2.2rem}}
"#;
pub const JS: &str = "";
pub fn router() -> Router<AppState> {
    Router::new().route("/home", get(index))
}

/// The home page's database figures. It's the page anonymous visitors and crawlers hit most, and
/// its counts scan the whole scores table, so they're refreshed at most every 30 seconds.
struct HomeData {
    registered: i64,
    submitted: i64,
    newest: Vec<User>,
    plays: Vec<ScoreRow>,
    maps: std::collections::HashMap<String, crate::beatmaps::Beatmap>,
}

static HOME: tokio::sync::Mutex<Option<(std::time::Instant, std::sync::Arc<HomeData>)>> = tokio::sync::Mutex::const_new(None);

async fn home_data(app: &AppState) -> anyhow::Result<std::sync::Arc<HomeData>> {
    // Held across the queries, so concurrent misses share one refresh.
    let mut cached = HOME.lock().await;
    if let Some((at, data)) = cached.as_ref()
        && at.elapsed() < std::time::Duration::from_secs(30)
    {
        return Ok(data.clone());
    }
    let registered: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE NOT is_bot AND (privileges & 1)=1").fetch_one(&app.db).await?;
    let submitted: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scores s JOIN users u ON u.id=s.user_id WHERE NOT u.is_bot AND (u.privileges & 1)=1")
            .fetch_one(&app.db)
            .await?;
    let newest: Vec<User> =
        sqlx::query_as("SELECT * FROM users WHERE NOT is_bot AND (privileges & 1)=1 ORDER BY created_at DESC, id DESC LIMIT 6")
            .fetch_all(&app.db)
            .await?;
    let plays: Vec<ScoreRow> = sqlx::query_as("SELECT s.*,u.username,u.country FROM scores s JOIN users u ON u.id=s.user_id WHERE s.created_at>=unixepoch()-604800 AND s.passed=1 AND s.unranked=0 AND s.pp>0 AND NOT u.is_bot AND (u.privileges & 1)=1 ORDER BY s.pp DESC,s.id DESC LIMIT 8").fetch_all(&app.db).await?;
    let maps = fmt::maps_for(app, plays.iter().map(|s| s.beatmap_md5.as_str())).await?;
    let data = std::sync::Arc::new(HomeData { registered, submitted, newest, plays, maps });
    *cached = Some((std::time::Instant::now(), data.clone()));
    Ok(data)
}

pub async fn index(State(app): State<AppState>, viewer: Viewer) -> PageResult {
    let data = home_data(&app).await?;
    let HomeData { registered, submitted, newest, plays, maps } = &*data;
    let (registered, submitted) = (*registered, *submitted);
    let mut online = app.online.users();
    online.sort_by_cached_key(|session| session.identity.username.to_lowercase());
    let stable = app.online.stable_sessions().len();
    let lazer = app.online.lazer_sessions().len();
    Ok(layout(
        &app,
        &viewer,
        "",
        html! {
            section.home-hero {
                span.badge { "A shared home for stable & lazer" }
                h1 { (app.config.server.name) }
                p { "Find your next favourite map. Chase a personal best. Play together on a private osu! server with shared accounts and performance." }
                a.button href="/rankings" { "Explore the rankings →" }
            }
            section.card { div.stats {
                div.stat { div.label { "Online · stable" } div.value { (stable) } }
                div.stat { div.label { "Online · lazer" } div.value { (lazer) } }
                div.stat { div.label { "Registered players" } div.value { (fmt::number(registered)) } }
                div.stat { div.label { "Scores submitted" } div.value { (fmt::number(submitted)) } }
            } }
            div.grid.two {
                section.card.home-play { h2 { "How to play" }
                    h3 { "osu!stable" } p.muted { "Launch your client with this devserver argument:" }
                    code { "osu!.exe -devserver " (app.config.domain) }
                    h3 { "osu!lazer (experimental)" } p.muted { "lazer needs the lazer-server launcher, which isn't publicly available yet. With it:" }
                    code { "lazer-server " (app.config.web_base()) }
                    p.muted { "Use your server account in either client. Your pp and friends come with you." }
                    a href="/register" { "Create an account →" }
                }
                section.card { h2 { "Online now" }
                    @if online.is_empty() { p.empty-state { "It's quiet here. Open your client and be the first to play." } }
                    @else { div.home-online { @for session in &online { a href={ "/users/" (session.identity.id) } { (fmt::avatar(i64::from(session.identity.id),36)) (session.identity.username) } } } }
                }
            }
            section.card { h2 { "This week's top plays" } p.muted { "The highest performance scores submitted in the last seven days." }
                @if plays.is_empty() { p.empty-state { "No ranked plays this week yet. The next great score could be yours." } }
                @else { @for score in plays.iter() { (super::users::score_row(score, maps, None, true, true)) } }
            }
            section.card { h2 { "New faces" }
                @if newest.is_empty() { p.empty-state { "The community starts with you. Create an account to join." } }
                @else { div.player-grid { @for player in newest.iter() { (super::users::player_tile(player)) } } }
            }
        },
    ))
}
