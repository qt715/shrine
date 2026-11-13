use super::{PageResult, SiteError, Viewer, fmt, layout};
use crate::state::AppState;
use axum::{
    Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    routing::get,
};
use maud::html;
use serde::Deserialize;
use sqlx::{AssertSqlSafe, FromRow};

pub const CSS: &str = ".ranking-filter{display:flex;align-items:end;gap:12px;flex-wrap:wrap;margin:18px 0}.ranking-filter label{margin:0}.ranking-player{display:flex;align-items:center;gap:10px}.ranking-table{min-width:720px}.ranking-table .rank{font-size:1.2rem;font-weight:700}.ranking-table .ranking-value{font-weight:700;color:var(--accent)}";
pub const JS: &str = "document.querySelectorAll('[data-ranking-country]').forEach(select=>select.addEventListener('change',()=>select.form.requestSubmit()));";
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/rankings", get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/rankings/osu/performance")]) }))
        .route("/rankings/{mode}/{kind}", get(index))
}
#[derive(Deserialize)]
struct Filters {
    country: Option<String>,
    page: Option<i64>,
}
#[derive(FromRow)]
struct RankedPlayer {
    id: i64,
    username: String,
    country: String,
    accuracy: f64,
    playcount: i64,
    pp: f64,
    ranked_score: i64,
    count_xh: i64,
    count_x: i64,
    count_sh: i64,
    count_s: i64,
    count_a: i64,
}
async fn index(
    State(app): State<AppState>,
    viewer: Viewer,
    Path((slug, kind)): Path<(String, String)>,
    Query(filter): Query<Filters>,
) -> PageResult {
    let mode = fmt::parse_mode(&slug).ok_or(SiteError::NotFound)?;
    let performance = match kind.as_str() {
        "performance" => true,
        "score" => false,
        _ => return Err(SiteError::NotFound),
    };
    let country = filter.country.unwrap_or_default().to_ascii_uppercase();
    if !country.is_empty() && (country.len() != 2 || !country.bytes().all(|b| b.is_ascii_uppercase())) {
        return Err(SiteError::BadRequest("Choose a two-letter country code.".into()));
    }
    let page = filter.page.unwrap_or(1).clamp(1, 1_000_000);
    let eligible = if performance { " AND s.pp>0" } else { "" };
    let order = if performance { "s.pp" } else { "s.ranked_score" };
    let countries:Vec<String>=sqlx::query_scalar(AssertSqlSafe(format!("SELECT DISTINCT u.country FROM user_stats s JOIN users u ON u.id=s.user_id WHERE s.mode=? AND s.playcount>0 AND u.id!=1 AND (u.privileges & 1)=1{eligible} ORDER BY u.country")))
        .bind(mode).fetch_all(&app.db).await?;
    let rows:Vec<RankedPlayer>=sqlx::query_as(AssertSqlSafe(format!("SELECT u.id,u.username,u.country,s.accuracy,s.playcount,s.pp,s.ranked_score,s.count_xh,s.count_x,s.count_sh,s.count_s,s.count_a FROM user_stats s JOIN users u ON u.id=s.user_id WHERE s.mode=? AND s.playcount>0 AND u.id!=1 AND (u.privileges & 1)=1{eligible} AND (?='' OR u.country=?) ORDER BY {order} DESC,u.id LIMIT 51 OFFSET ?")))
        .bind(mode).bind(&country).bind(&country).bind((page-1)*50).fetch_all(&app.db).await?;
    let href = |p| format!("/rankings/{slug}/{kind}?country={country}&page={p}");
    Ok(layout(
        &app,
        &viewer,
        "Rankings",
        html! {
            h1 { "The leaderboard" } p.muted { "Every personal best moves you forward." }
            (fmt::mode_tabs(mode,|m|format!("/rankings/{m}/{kind}?country={country}")))
            nav.tabs aria-label="Ranking type" {
                a class=(if performance {"active"} else {""}) href={ "/rankings/" (slug) "/performance?country=" (country) } { "Performance" }
                a class=(if !performance {"active"} else {""}) href={ "/rankings/" (slug) "/score?country=" (country) } { "Ranked score" }
            }
            section.card {
                h2 { (fmt::mode_name(mode)) " · " (if performance {"Performance"} else {"Ranked score"}) }
                form.ranking-filter method="get" {
                    label { span { "Country" } select name="country" data-ranking-country { option value="" selected[country.is_empty()] { "All countries" } @for cc in &countries { option value=(cc) selected[*cc==country] { (cc) } } } }
                    button type="submit" { "Apply filter" }
                }
                @if rows.is_empty() { p.empty-state { "No ranked players here yet. Try another country or mode." } }
                @else { div.table-scroll { table.ranking-table {
                    thead { tr { th { "Rank" } th { "Player" } th.right { "Accuracy" } th.right { "Plays" } th.right { (if performance {"pp"} else {"Ranked score"}) } th.right { "SS" } th.right { "S" } th.right { "A" } } }
                    tbody { @for (i,row) in rows.iter().take(50).enumerate() { tr {
                        td.rank { "#" ((page-1)*50+i as i64+1) }
                        td { div.ranking-player { (fmt::avatar(row.id,36)) (fmt::user_link(row.id,&row.username,&row.country)) } }
                        td.right { (fmt::accuracy(row.accuracy)) } td.right { (fmt::number(row.playcount)) }
                        td.right.ranking-value { @if performance { (fmt::pp(row.pp)) } @else { (fmt::number(row.ranked_score)) } }
                        td.right { (fmt::number(row.count_xh+row.count_x)) } td.right { (fmt::number(row.count_sh+row.count_s)) } td.right { (fmt::number(row.count_a)) }
                    } } }
                } } }
                (fmt::pagination(page,rows.len()>50,href))
            }
        },
    ))
}
