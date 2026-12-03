use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{failure, j};
use crate::fastjson::Json;
use crate::{lazer::auth::BearerUser, state::AppState, users, web::form::FormFields};

#[derive(Deserialize)]
pub struct Params {
    commentable_type: String,
    commentable_id: i64,
    parent_id: Option<i64>,
    #[serde(default = "first_page")]
    page: i64,
    sort: Option<String>,
}
fn first_page() -> i64 {
    1
}
#[derive(sqlx::FromRow)]
struct Comment {
    id: i64,
    user_id: i64,
    commentable_type: String,
    commentable_id: i64,
    parent_id: Option<i64>,
    message: String,
    created_at: i64,
    deleted_at: Option<i64>,
}
pub async fn list(State(app): State<AppState>, user: BearerUser, Query(q): Query<Params>) -> Response {
    match bundle(&app, user.id, &q).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => failure(e),
    }
}
async fn bundle(app: &AppState, user: i32, q: &Params) -> anyhow::Result<Value> {
    let order = match q.sort.as_deref() {
        Some("old") => "c.id ASC",
        Some("top") => "(SELECT COUNT(*) FROM lazer_comment_votes v WHERE v.comment_id=c.id) DESC,c.id DESC",
        _ => "c.id DESC",
    };
    let sql = format!(
        "SELECT c.* FROM lazer_comments c WHERE c.commentable_type=? AND c.commentable_id=? AND c.parent_id IS ? ORDER BY {order} LIMIT 21 OFFSET ?"
    );
    let mut rows: Vec<Comment> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(&q.commentable_type)
        .bind(q.commentable_id)
        .bind(q.parent_id)
        .bind((q.page.max(1) - 1) * 20)
        .fetch_all(&app.db)
        .await?;
    let more = rows.len() > 20;
    rows.truncate(20);
    let mut comments = Vec::with_capacity(rows.len());
    let mut user_json = Vec::new();
    let mut votes = Vec::new();
    for c in rows {
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM lazer_comment_votes WHERE comment_id=?").bind(c.id).fetch_one(&app.db).await?;
        let voted: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM lazer_comment_votes WHERE comment_id=? AND user_id=?)")
            .bind(c.id)
            .bind(user)
            .fetch_one(&app.db)
            .await?;
        if voted {
            votes.push(c.id);
        }
        let replies: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM lazer_comments WHERE parent_id=?").bind(c.id).fetch_one(&app.db).await?;
        if let Some(u) = users::by_id(&app.db, c.user_id).await? {
            user_json.push(j::compact_user(app, u.id, &u.username, &u.country));
        }
        comments.push(json!({"id":c.id,"user_id":c.user_id,"parent_id":c.parent_id,"commentable_id":c.commentable_id,"commentable_type":c.commentable_type,"message":if c.deleted_at.is_some(){""}else{&c.message},"message_html":null,"created_at":j::iso(c.created_at),"updated_at":j::iso(c.created_at),"deleted_at":c.deleted_at.map(j::iso),"replies_count":replies,"votes_count":count,"pinned":false}));
    }
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM lazer_comments WHERE commentable_type=? AND commentable_id=?")
        .bind(&q.commentable_type)
        .bind(q.commentable_id)
        .fetch_one(&app.db)
        .await?;
    let top: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM lazer_comments WHERE commentable_type=? AND commentable_id=? AND parent_id IS NULL")
            .bind(&q.commentable_type)
            .bind(q.commentable_id)
            .fetch_one(&app.db)
            .await?;
    Ok(
        json!({"commentable_meta":[{"id":q.commentable_id,"type":q.commentable_type,"title":"Shrine comments","url":"","current_user_attributes":{"can_new_comment_reason":null}}],"comments":comments,"included_comments":[],"pinned_comments":[],"users":user_json,"user_votes":votes,"has_more":more,"has_more_id":null,"total":total,"top_level_count":top,"user_follow":false}),
    )
}
pub async fn post(State(app): State<AppState>, user: BearerUser, form: FormFields) -> Response {
    let kind = form.text("comment[commentable_type]").unwrap_or_default();
    let id = form.text("comment[commentable_id]").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let message = form.text("comment[message]").unwrap_or_default().trim();
    let parent = form.text("comment[parent_id]").and_then(|v| v.parse::<i64>().ok());
    if !matches!(kind, "beatmapset" | "news_post" | "newspost" | "build") || id <= 0 || message.is_empty() || message.len() > 10000 {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if let Some(parent) = parent {
        let valid: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM lazer_comments WHERE id=? AND commentable_type=? AND commentable_id=?)")
                .bind(parent)
                .bind(kind)
                .bind(id)
                .fetch_one(&app.db)
                .await
                .unwrap_or(false);
        if !valid {
            return StatusCode::BAD_REQUEST.into_response();
        }
    }
    if let Err(e) = sqlx::query("INSERT INTO lazer_comments(user_id,commentable_type,commentable_id,parent_id,message) VALUES(?,?,?,?,?)")
        .bind(user.id)
        .bind(kind)
        .bind(id)
        .bind(parent)
        .bind(message)
        .execute(&app.db)
        .await
    {
        return failure(e);
    }
    list(State(app), user, Query(Params { commentable_type: kind.to_owned(), commentable_id: id, parent_id: parent, page: 1, sort: None }))
        .await
}
async fn target(app: &AppState, id: i64) -> anyhow::Result<Option<Comment>> {
    Ok(sqlx::query_as("SELECT * FROM lazer_comments WHERE id=?").bind(id).fetch_optional(&app.db).await?)
}
pub async fn delete(State(app): State<AppState>, user: BearerUser, Path(id): Path<i64>) -> Response {
    let c = match target(&app, id).await {
        Ok(Some(c)) => c,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return failure(e),
    };
    if c.user_id != i64::from(user.id) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Err(e) = sqlx::query("UPDATE lazer_comments SET deleted_at=unixepoch(),message='' WHERE id=?").bind(id).execute(&app.db).await {
        return failure(e);
    }
    list(
        State(app),
        user,
        Query(Params {
            commentable_type: c.commentable_type,
            commentable_id: c.commentable_id,
            parent_id: c.parent_id,
            page: 1,
            sort: None,
        }),
    )
    .await
}
pub async fn vote(State(app): State<AppState>, user: BearerUser, Path(id): Path<i64>) -> Response {
    set_vote(app, user, id, true).await
}
pub async fn unvote(State(app): State<AppState>, user: BearerUser, Path(id): Path<i64>) -> Response {
    set_vote(app, user, id, false).await
}
async fn set_vote(app: AppState, user: BearerUser, id: i64, add: bool) -> Response {
    let c = match target(&app, id).await {
        Ok(Some(c)) => c,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return failure(e),
    };
    let sql = if add {
        "INSERT OR IGNORE INTO lazer_comment_votes(user_id,comment_id) VALUES(?,?)"
    } else {
        "DELETE FROM lazer_comment_votes WHERE user_id=? AND comment_id=?"
    };
    if let Err(e) = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(user.id).bind(id).execute(&app.db).await {
        return failure(e);
    }
    list(
        State(app),
        user,
        Query(Params {
            commentable_type: c.commentable_type,
            commentable_id: c.commentable_id,
            parent_id: c.parent_id,
            page: 1,
            sort: None,
        }),
    )
    .await
}
